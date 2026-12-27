use super::{budget, BAD_MODEL, MAX_BYTES, MAX_POINTS};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

pub type Point = [f64; 3];
#[derive(Clone, Debug)]
pub struct Bounds {
    pub low: Point,
    pub high: Point,
}
#[derive(Clone, Debug)]
pub struct Model {
    pub name: String,
    pub bounds: Bounds,
    /// Convex XY footprint in millimeters, counterclockwise.
    pub footprint: Vec<[f64; 2]>,
    pub(crate) resources: Vec<Tag>,
    pub(crate) items: Vec<Tag>,
}
#[derive(Clone, Debug)]
pub(crate) struct Tag {
    pub name: String,
    pub attrs: BTreeMap<String, String>,
    pub end: bool,
    pub empty: bool,
}
impl Tag {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            attrs: BTreeMap::new(),
            end: false,
            empty: true,
        }
    }
    pub fn value(&self, key: &str) -> Result<&str, String> {
        self.attrs
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| BAD_MODEL.into())
    }
    pub fn number(&self, key: &str) -> Result<f64, String> {
        number(self.value(key)?)
    }
    pub fn id(&self, key: &str) -> Result<u32, String> {
        let id = self.value(key)?.parse::<u32>().map_err(|_| BAD_MODEL)?;
        if id == 0 || id > 64_000_000 {
            return Err(BAD_MODEL.into());
        }
        Ok(id)
    }
}
fn number(text: &str) -> Result<f64, String> {
    let v: f64 = text.parse().map_err(|_| BAD_MODEL)?;
    if !v.is_finite() || v.abs() > 1e8 {
        return Err(BAD_MODEL.into());
    }
    Ok(v)
}

pub fn read(path: &Path) -> Result<Model, String> {
    read_at(path, Instant::now())
}
pub(crate) fn read_at(path: &Path, start: Instant) -> Result<Model, String> {
    let size = std::fs::metadata(path).map_err(|_| BAD_MODEL)?.len();
    if size > MAX_BYTES {
        return Err(
            "Models over 64 MiB are not supported yet for plate placement. Export a smaller model."
                .into(),
        );
    }
    match crate::upload::ModelKind::from_name(path) {
        Some(crate::upload::ModelKind::Stl) => stl(path, size, start),
        Some(crate::upload::ModelKind::ThreeMf) => three_mf(path, start),
        _ => Err(super::SLICED.into()),
    }
}
fn name(path: &Path) -> String {
    crate::history::label(&path.file_name().unwrap_or_default().to_string_lossy())
}

fn stl(path: &Path, size: u64, start: Instant) -> Result<Model, String> {
    let mut reader = BufReader::new(File::open(path).map_err(|_| BAD_MODEL)?);
    let mut header = [0u8; 84];
    let binary = reader.read_exact(&mut header).is_ok();
    let count = header
        .get(80..84)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0);
    let binary = binary && Some(size) == 84u64.checked_add(u64::from(count) * 50);
    let mut points = Vec::new();
    if binary {
        if count as usize > MAX_POINTS / 3 {
            return Err(limit());
        }
        for _ in 0..count {
            budget(start)?;
            let mut triangle = [0u8; 50];
            reader.read_exact(&mut triangle).map_err(|_| BAD_MODEL)?;
            let mut values = Vec::new();
            for b in triangle.get(..48).ok_or(BAD_MODEL)?.as_chunks::<4>().0 {
                let v = f64::from(f32::from_le_bytes(*b));
                if !v.is_finite() {
                    return Err(BAD_MODEL.into());
                }
                values.push(v);
            }
            for vertex in values.get(3..).ok_or(BAD_MODEL)?.as_chunks::<3>().0 {
                points.push(*vertex);
            }
        }
    } else {
        reader.seek(SeekFrom::Start(0)).map_err(|_| BAD_MODEL)?;
        let mut line = String::new();
        let mut state = 0;
        loop {
            budget(start)?;
            line.clear();
            if (&mut reader)
                .take(1025)
                .read_line(&mut line)
                .map_err(|_| BAD_MODEL)?
                == 0
            {
                break;
            }
            if line.len() > 1024 {
                return Err(BAD_MODEL.into());
            }
            let words: Vec<_> = line.split_ascii_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            let first = words.first().copied().unwrap_or_default();
            match (state, first) {
                (0, "solid") => state = 1,
                (1, "facet") if words.get(1) == Some(&"normal") && words.len() == 5 => {
                    for w in words.iter().skip(2) {
                        number(w)?;
                    }
                    state = 2;
                }
                (2, "outer") if words.get(1) == Some(&"loop") && words.len() == 2 => state = 3,
                (3..=5, "vertex") if words.len() == 4 => {
                    if points.len() >= MAX_POINTS {
                        return Err(limit());
                    }
                    points.push([
                        number(words.get(1).ok_or(BAD_MODEL)?)?,
                        number(words.get(2).ok_or(BAD_MODEL)?)?,
                        number(words.get(3).ok_or(BAD_MODEL)?)?,
                    ]);
                    state += 1;
                }
                (6, "endloop") if words.len() == 1 => state = 7,
                (7, "endfacet") if words.len() == 1 => state = 1,
                (1, "endsolid") => state = 0,
                _ => return Err(BAD_MODEL.into()),
            }
        }
        if state != 0 {
            return Err(BAD_MODEL.into());
        }
    }
    if points.is_empty() {
        return Err(BAD_MODEL.into());
    }
    let mut resources = Vec::new();
    let mut tag = Tag::new("object");
    tag.empty = false;
    tag.attrs.insert("id".into(), "1".into());
    tag.attrs.insert("name".into(), name(path));
    tag.attrs.insert("type".into(), "model".into());
    resources.push(tag);
    for n in ["mesh", "vertices"] {
        let mut t = Tag::new(n);
        t.empty = false;
        resources.push(t);
    }
    for [x, y, z] in &points {
        let mut t = Tag::new("vertex");
        t.attrs = BTreeMap::from([
            ("x".into(), x.to_string()),
            ("y".into(), y.to_string()),
            ("z".into(), z.to_string()),
        ]);
        resources.push(t);
    }
    close(&mut resources, "vertices");
    let mut t = Tag::new("triangles");
    t.empty = false;
    resources.push(t);
    for n in (0..points.len()).step_by(3) {
        let mut t = Tag::new("triangle");
        for (key, v) in [("v1", n), ("v2", n + 1), ("v3", n + 2)] {
            t.attrs.insert(key.into(), v.to_string());
        }
        resources.push(t);
    }
    for n in ["triangles", "mesh", "object"] {
        close(&mut resources, n);
    }
    let mut item = Tag::new("item");
    item.attrs.insert("objectid".into(), "1".into());
    finish(name(path), points, resources, vec![item])
}
fn close(tags: &mut Vec<Tag>, name: &str) {
    let mut t = Tag::new(name);
    t.end = true;
    t.empty = false;
    tags.push(t);
}
fn limit() -> String {
    "Plate models with more than 600000 vertices, triangles, or expanded points are not supported yet. Export a simpler mesh.".into()
}

#[derive(Default)]
struct Object {
    points: Vec<Point>,
    components: Vec<(u32, Transform)>,
}
pub(crate) type Transform = [f64; 12];
pub(crate) const IDENTITY: Transform = [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.];
pub(crate) fn transform(t: &Tag, unit: f64) -> Result<Transform, String> {
    let Some(text) = t.attrs.get("transform") else {
        return Ok(IDENTITY);
    };
    let mut result = IDENTITY;
    let mut words = text.split_ascii_whitespace();
    for (i, v) in result.iter_mut().enumerate() {
        *v = number(words.next().ok_or(BAD_MODEL)?)? * if i >= 9 { unit } else { 1.0 };
    }
    if words.next().is_some() {
        return Err(BAD_MODEL.into());
    }
    Ok(result)
}
fn apply([x, y, z]: Point, t: Transform) -> Result<Point, String> {
    let [a, b, c, d, e, f, g, h, i, j, k, l] = t;
    let p = [
        x * a + y * d + z * g + j,
        x * b + y * e + z * h + k,
        x * c + y * f + z * i + l,
    ];
    if p.iter().any(|v| !v.is_finite() || v.abs() > 1e8) {
        return Err(BAD_MODEL.into());
    }
    Ok(p)
}

fn three_mf(path: &Path, start: Instant) -> Result<Model, String> {
    let mut zip =
        zip::ZipArchive::new(File::open(path).map_err(|_| BAD_MODEL)?).map_err(|_| BAD_MODEL)?;
    if zip.len() > 256 {
        return Err(limit());
    }
    for entry in zip.file_names().flatten() {
        let lower = entry.to_ascii_lowercase();
        if lower.ends_with(".gcode") || lower.ends_with(".bgcode") {
            return Err(super::SLICED.into());
        }
        if lower.starts_with("cura/")
            || lower.starts_with("metadata/")
                && (lower.ends_with(".config")
                    || lower.ends_with(".ini")
                    || lower.ends_with(".json"))
        {
            return Err(super::PROJECT.into());
        }
        if lower.ends_with(".model") && entry != "3D/3dmodel.model" {
            return Err("Plate placement of 3MF resources in other model files is not supported yet. Export a single core 3MF model.".into());
        }
    }
    let model = zip.by_name("3D/3dmodel.model").map_err(|_| BAD_MODEL)?;
    if model.size() > MAX_BYTES {
        return Err(limit());
    }
    let mut reader = BufReader::new(model.take(MAX_BYTES + 1));
    let mut raw = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut resources = Vec::new();
    let mut items = Vec::new();
    let mut objects: BTreeMap<u32, Object> = BTreeMap::new();
    let mut resource_ids = std::collections::BTreeSet::new();
    let mut open: Option<(u32, Object)> = None;
    let mut unit = 1.0;
    let mut vertices = 0usize;
    let mut triangles = 0usize;
    let mut tags = 0usize;
    let mut root = false;
    while crate::slicer::placement::next_tag(&mut reader, &mut raw).ok_or(BAD_MODEL)? {
        budget(start)?;
        if raw.starts_with(b"!--") || raw.starts_with(b"?") {
            continue;
        }
        let t = parse_tag(&raw)?;
        if t.name != "model" && t.attrs.keys().any(|k| k.contains(':')) {
            return Err(extensions());
        }
        tags += 1;
        if tags > 2_000_000 {
            return Err(limit());
        }
        if t.end {
            if stack.pop().as_deref() != Some(&t.name) {
                return Err(BAD_MODEL.into());
            }
            if t.name == "object" {
                let (id, o) = open.take().ok_or(BAD_MODEL)?;
                if objects.len() >= 4096 || objects.insert(id, o).is_some() {
                    return Err(BAD_MODEL.into());
                }
            }
        }
        let parent = stack.last().map(String::as_str);
        let in_resources = stack.iter().any(|s| s == "resources");
        if !t.end {
            if parent == Some("resources")
                && (resource_ids.len() >= 4096 || !resource_ids.insert(t.id("id")?))
            {
                return Err(BAD_MODEL.into());
            }
            match t.name.as_str() {
                "model" if stack.is_empty() && !root => {
                    root = true;
                    if t.attrs.get("xmlns").map(String::as_str)
                        != Some("http://schemas.microsoft.com/3dmanufacturing/core/2015/02")
                    {
                        return Err(BAD_MODEL.into());
                    }
                    for (k, v) in &t.attrs {
                        if k.starts_with("xmlns:") && !(k=="xmlns:m" && v=="http://schemas.microsoft.com/3dmanufacturing/material/2015/02") { return Err(extensions()); }
                    }
                    if t.attrs
                        .get("requiredextensions")
                        .is_some_and(|s| s.split_ascii_whitespace().any(|p| p != "m"))
                    {
                        return Err(extensions());
                    }
                    unit = match t
                        .attrs
                        .get("unit")
                        .map(String::as_str)
                        .unwrap_or("millimeter")
                    {
                        "micron" => 0.001,
                        "millimeter" => 1.,
                        "centimeter" => 10.,
                        "inch" => 25.4,
                        "foot" => 304.8,
                        "meter" => 1000.,
                        _ => return Err(BAD_MODEL.into()),
                    };
                }
                "object" if parent == Some("resources") => {
                    if open.is_some() || t.empty {
                        return Err(BAD_MODEL.into());
                    }
                    open = Some((t.id("id")?, Object::default()));
                }
                "vertex" if parent == Some("vertices") => {
                    vertices += 1;
                    if vertices > MAX_POINTS {
                        return Err(limit());
                    }
                    open.as_mut().ok_or(BAD_MODEL)?.1.points.push([
                        t.number("x")? * unit,
                        t.number("y")? * unit,
                        t.number("z")? * unit,
                    ]);
                }
                "triangle" if parent == Some("triangles") => {
                    triangles += 1;
                    if triangles > MAX_POINTS {
                        return Err(limit());
                    }
                    let o = &open.as_ref().ok_or(BAD_MODEL)?.1;
                    for key in ["v1", "v2", "v3"] {
                        let n: usize = t.value(key)?.parse().map_err(|_| BAD_MODEL)?;
                        if n >= o.points.len() {
                            return Err(BAD_MODEL.into());
                        }
                    }
                }
                "component" if parent == Some("components") => {
                    if t.attrs.keys().any(|k| k.ends_with("path")) {
                        return Err(extensions());
                    }
                    let id = t.id("objectid")?;
                    if !objects.contains_key(&id) {
                        return Err(BAD_MODEL.into());
                    }
                    let o = &mut open.as_mut().ok_or(BAD_MODEL)?.1;
                    if o.components.len() >= 4096 {
                        return Err(limit());
                    }
                    o.components.push((id, transform(&t, unit)?));
                }
                "item" if parent == Some("build") => {
                    if items.len() >= super::MAX_PARTS {
                        return Err(limit());
                    }
                    if !objects.contains_key(&t.id("objectid")?)
                        || t.attrs.keys().any(|k| k.ends_with("path"))
                    {
                        return Err(BAD_MODEL.into());
                    }
                    if t.attrs.get("printable").is_none_or(|s| s != "0") {
                        items.push(t.clone());
                    }
                }
                "resources" | "build" if parent == Some("model") => {}
                "metadata" if parent == Some("model") => {}
                "mesh" | "components" if parent == Some("object") => {}
                "vertices" | "triangles" if parent == Some("mesh") => {}
                "basematerials" | "m:colorgroup" if parent == Some("resources") => {
                    t.id("id")?;
                }
                "base" if parent == Some("basematerials") => {}
                "m:color" if parent == Some("m:colorgroup") => {}
                _ => return Err(extensions()),
            }
        }
        if in_resources {
            resources.push(t.clone());
        }
        // Keep all model coordinates and translations in mm in the retained resource tags.
        if let Some(last) = resources.last_mut().filter(|_| in_resources) {
            if !last.end && last.name == "vertex" {
                for k in ["x", "y", "z"] {
                    let v = last.number(k)? * unit;
                    last.attrs.insert(k.into(), v.to_string());
                }
            }
            if !last.end && last.attrs.contains_key("transform") {
                let tr = transform(last, unit)?;
                last.attrs.insert(
                    "transform".into(),
                    tr.iter().map(f64::to_string).collect::<Vec<_>>().join(" "),
                );
            }
        }
        if !t.end && !t.empty {
            if stack.len() >= 32 {
                return Err(limit());
            }
            stack.push(t.name);
        }
    }
    if !root || !stack.is_empty() || triangles == 0 || items.is_empty() {
        return Err(BAD_MODEL.into());
    }
    let mut points = Vec::new();
    for item in &mut items {
        let tr = transform(item, unit)?;
        item.attrs.insert(
            "transform".into(),
            tr.iter().map(f64::to_string).collect::<Vec<_>>().join(" "),
        );
        collect(
            item.id("objectid")?,
            &objects,
            &mut vec![tr],
            &mut points,
            start,
        )?;
    }
    finish(name(path), points, resources, items)
}
fn extensions() -> String {
    "Plate placement of this 3MF extension or resource is not supported yet. Export a core 3MF with base materials or color groups, or an STL.".into()
}
fn collect(
    id: u32,
    objects: &BTreeMap<u32, Object>,
    transforms: &mut Vec<Transform>,
    points: &mut Vec<Point>,
    start: Instant,
) -> Result<(), String> {
    budget(start)?;
    if transforms.len() > 32 {
        return Err(limit());
    }
    let object = objects.get(&id).ok_or(BAD_MODEL)?;
    for p in &object.points {
        if points.len() >= MAX_POINTS {
            return Err(limit());
        }
        let mut p = *p;
        for tr in transforms.iter().rev() {
            p = apply(p, *tr)?;
        }
        points.push(p);
    }
    for (id, tr) in &object.components {
        transforms.push(*tr);
        collect(*id, objects, transforms, points, start)?;
        transforms.pop();
    }
    Ok(())
}

pub(crate) fn parse_tag(raw: &[u8]) -> Result<Tag, String> {
    let raw = std::str::from_utf8(raw).map_err(|_| BAD_MODEL)?.trim();
    let end = raw.starts_with('/');
    let empty = raw.ends_with('/');
    let raw = raw.trim_start_matches('/').trim_end_matches('/').trim();
    let at = raw.find(char::is_whitespace).unwrap_or(raw.len());
    let name = raw.get(..at).ok_or(BAD_MODEL)?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
    {
        return Err(BAD_MODEL.into());
    }
    let mut rest = raw.get(at..).ok_or(BAD_MODEL)?.trim();
    let mut attrs = BTreeMap::new();
    while !rest.is_empty() {
        if attrs.len() >= 64 {
            return Err(limit());
        }
        let (k, v) = rest.split_once('=').ok_or(BAD_MODEL)?;
        let k = k.trim();
        let v = v.trim_start();
        if k.is_empty()
            || !k
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
        {
            return Err(BAD_MODEL.into());
        }
        let quote = v.chars().next().ok_or(BAD_MODEL)?;
        if quote != '\'' && quote != '"' {
            return Err(BAD_MODEL.into());
        }
        let v = v.get(1..).ok_or(BAD_MODEL)?;
        let at = v.find(quote).ok_or(BAD_MODEL)?;
        let encoded = v.get(..at).ok_or(BAD_MODEL)?;
        if encoded.len() > 1024 {
            return Err(BAD_MODEL.into());
        }
        let value = crate::slicer::placement::unescape(encoded.as_bytes());
        if value.chars().any(|c| c.is_control()) {
            return Err(BAD_MODEL.into());
        }
        if attrs.insert(k.into(), value).is_some() {
            return Err(BAD_MODEL.into());
        }
        rest = v.get(at + 1..).ok_or(BAD_MODEL)?.trim();
    }
    Ok(Tag {
        name: name.into(),
        attrs,
        end,
        empty,
    })
}

fn finish(
    name: String,
    points: Vec<Point>,
    resources: Vec<Tag>,
    items: Vec<Tag>,
) -> Result<Model, String> {
    let first = *points.first().ok_or(BAD_MODEL)?;
    let mut bounds = Bounds {
        low: first,
        high: first,
    };
    for p in &points {
        for ((lo, hi), v) in bounds.low.iter_mut().zip(&mut bounds.high).zip(p) {
            if !v.is_finite() || v.abs() > 1e8 {
                return Err(BAD_MODEL.into());
            }
            *lo = lo.min(*v);
            *hi = hi.max(*v);
        }
    }
    let mut xy: Vec<[f64; 2]> = points.into_iter().map(|[x, y, _]| [x, y]).collect();
    // Full lexicographic order is needed for the monotone chain.
    xy.sort_by(|a, b| {
        let [ax, ay] = *a;
        let [bx, by] = *b;
        ax.total_cmp(&bx).then(ay.total_cmp(&by))
    });
    xy.dedup();
    fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
        let [ax, ay] = a;
        let [bx, by] = b;
        let [cx, cy] = c;
        (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
    }
    let mut hull = Vec::new();
    for iter in [
        xy.iter().collect::<Vec<_>>(),
        xy.iter().rev().collect::<Vec<_>>(),
    ] {
        let base = hull.len();
        for p in iter {
            while hull.len() >= base + 2
                && cross(
                    *hull.get(hull.len() - 2).ok_or(BAD_MODEL)?,
                    *hull.last().ok_or(BAD_MODEL)?,
                    *p,
                ) <= 0.0
            {
                hull.pop();
            }
            hull.push(*p);
        }
        hull.pop();
    }
    Ok(Model {
        name,
        bounds,
        footprint: hull,
        resources,
        items,
    })
}
