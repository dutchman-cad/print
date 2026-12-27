use super::{budget, model::Tag, Layout, Model, BAD_MODEL, MAX_BYTES};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn tag(t: &Tag, ids: &BTreeMap<u32, u32>) -> Result<String, String> {
    let mut out = format!("<{}{}", if t.end { "/" } else { "" }, t.name);
    for (k, v) in &t.attrs {
        let v = if matches!(k.as_str(), "id" | "objectid" | "pid") {
            ids.get(&t.id(k)?).ok_or(BAD_MODEL)?.to_string()
        } else {
            v.clone()
        };
        out.push_str(&format!(" {k}=\"{}\"", escape(&v)));
    }
    out.push_str(if t.empty { "/>" } else { ">" });
    Ok(out)
}
fn matrix(p: &super::Placement) -> String {
    let [x, y, z] = p.translation;
    let rot = match p.quarter_turns % 4 {
        0 => "1 0 0 0 1 0",
        1 => "0 1 0 -1 0 0",
        2 => "-1 0 0 0 -1 0",
        _ => "0 -1 0 1 0 0",
    };
    format!("{rot} 0 0 1 {x} {y} {z}")
}
/// Creates a new private 3MF. Resources are stored once per source and referenced by build items.
/// Refuses an existing output rather than risking its contents on an interrupted write.
pub fn write(path: &Path, models: &[Model], layout: &Layout) -> Result<(), String> {
    if models.len() > super::MAX_FILES
        || layout.placements.is_empty()
        || layout.placements.len() > super::MAX_PARTS
        || layout.parts != layout.placements.len()
    {
        return Err(BAD_MODEL.into());
    }
    let start = Instant::now();
    let mut xml=String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:m=\"http://schemas.microsoft.com/3dmanufacturing/material/2015/02\"><resources>");
    for (index, m) in models.iter().enumerate() {
        let offset = u32::try_from(index).map_err(|_| BAD_MODEL)? * 1_000_000;
        let mut ids = BTreeMap::new();
        for t in &m.resources {
            if !t.end && t.attrs.contains_key("id") {
                if ids.len() >= 4096 {
                    return Err(BAD_MODEL.into());
                }
                let next = u32::try_from(ids.len() + 1).map_err(|_| BAD_MODEL)? + offset;
                if ids.insert(t.id("id")?, next).is_some() {
                    return Err(BAD_MODEL.into());
                }
            }
        }
        for t in &m.resources {
            budget(start)?;
            xml.push_str(&tag(t, &ids)?);
            if xml.len() as u64 > MAX_BYTES {
                return Err("The combined plate exceeds 64 MiB. Use simpler models.".into());
            }
        }
        let id = offset + 900_000;
        xml.push_str(&format!(
            "<object id=\"{id}\" name=\"{}\" type=\"model\"><components>",
            escape(&m.name)
        ));
        for item in &m.items {
            let mut item = item.clone();
            item.name = "component".into();
            item.empty = true;
            item.attrs.remove("printable");
            xml.push_str(&tag(&item, &ids)?);
        }
        xml.push_str("</components></object>");
    }
    xml.push_str("</resources><build>");
    for p in &layout.placements {
        if p.model >= models.len() || p.translation.iter().any(|v| !v.is_finite()) {
            return Err(BAD_MODEL.into());
        }
        let id = u32::try_from(p.model).map_err(|_| BAD_MODEL)? * 1_000_000 + 900_000;
        xml.push_str(&format!(
            "<item objectid=\"{id}\" transform=\"{}\"/>",
            matrix(p)
        ));
    }
    xml.push_str("</build></model>");
    if xml.len() as u64 > MAX_BYTES {
        return Err("The combined plate exceeds 64 MiB. Use simpler models.".into());
    }
    let mut data = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut data);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o600);
        for (name,text) in [
            ("[Content_Types].xml","<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>"),
            ("_rels/.rels","<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>"),
            ("3D/3dmodel.model",xml.as_str()),
            ("Dutchman/plate.json",&serde_json::to_string(&Marker { parts: layout.parts, brim_width: layout.brim_width, brim_width_source: layout.brim_width_source }).map_err(|_| write_error())?),
        ] { zip.start_file(name,options).map_err(|_| write_error())?; zip.write_all(text.as_bytes()).map_err(|_| write_error())?; }
        zip.finish().map_err(|_| write_error())?;
    }
    save_bytes(path, data.get_ref())
}
fn write_error() -> String {
    "Cannot write the plate. Choose a new output path in a writable private folder.".into()
}
fn save_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // The private writer handles atomic rename and interruption; binary content uses a separate
    // create-new private file because it cannot pass through a text writer.
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(|_| write_error())?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| write_error())
}

pub fn preview(path: &Path, models: &[Model], layout: &Layout) -> Result<(), String> {
    let start = Instant::now();
    let [left, front, right, back] = layout.bed;
    let width = right - left;
    let depth = back - front;
    if ![left, front, width, depth].iter().all(|v| v.is_finite()) || width <= 0. || depth <= 0. {
        return Err(BAD_MODEL.into());
    }
    // Seen from above with the front edge at the bottom, as a person stands at the printer.
    let flip = |y: f64| front + back - y;
    let mut svg=format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\"><title>Plate: {width} by {depth} mm, {} parts</title><rect x=\"{left}\" y=\"{front}\" width=\"{width}\" height=\"{depth}\" fill=\"white\" stroke=\"black\"/>",left-10.,front-10.,width+20.,depth+20.,layout.parts);
    svg.push_str(&format!("<text x=\"{left}\" y=\"{}\" font-size=\"4\">{width} x {depth} mm; {} parts; front of the bed at the bottom</text>",front-3.,layout.parts));
    if let (Some(width), Some(source)) = (layout.brim_width, layout.brim_width_source) {
        svg.push_str(&format!(
            "<desc>Brim reservation: {width} mm ({}).</desc>",
            source.name()
        ));
        svg.push_str(&format!(
            "<text x=\"{left}\" y=\"{}\" font-size=\"3\">Brim reservation: {width} mm ({})</text>",
            back + 5.,
            source.name()
        ));
    }
    super::validate_keep_out(&layout.keep_out)?;
    for &[x0, y0, x1, y1] in &layout.keep_out {
        let (y0, y1) = (flip(y1), flip(y0));
        svg.push_str(&format!("<rect x=\"{x0}\" y=\"{y0}\" width=\"{}\" height=\"{}\" fill=\"#fcc\" stroke=\"#900\"><title>Keep-out area</title></rect>",x1-x0,y1-y0));
    }
    for p in &layout.placements {
        let m = models.get(p.model).ok_or(BAD_MODEL)?;
        let [x, y, r, b] = p.rectangle;
        let (y, b) = (flip(b), flip(y));
        let mut points = String::new();
        for &[a, b] in &m.footprint {
            budget(start)?;
            let (a, b) = match p.quarter_turns % 4 {
                0 => (a, b),
                1 => (-b, a),
                2 => (-a, -b),
                _ => (b, -a),
            };
            let [tx, ty, _] = p.translation;
            points.push_str(&format!("{},{} ", a + tx, flip(b + ty)));
        }
        let name = escape(&m.name);
        svg.push_str(&format!("<rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#777\" stroke-dasharray=\"1 1\"/><polygon points=\"{points}\" fill=\"#cde\" stroke=\"#246\"><title>{name}: {} x {} mm</title></polygon><text x=\"{x}\" y=\"{}\" font-size=\"3\">{name}</text>",r-x,b-y,r-x,b-y,y+3.));
        if svg.len() as u64 > MAX_BYTES {
            return Err(BAD_MODEL.into());
        }
    }
    svg.push_str("</svg>");
    crate::private_write::Pending::create(path, &svg)
        .map_err(|_| write_error())?
        .keep();
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Marker {
    pub parts: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width_source: Option<super::BrimSource>,
}
pub(crate) fn part_count(path: &Path) -> Option<usize> {
    marker(path).map(|marker| marker.parts)
}
pub(super) fn marker(path: &Path) -> Option<Marker> {
    if crate::upload::ModelKind::from_name(path) != Some(crate::upload::ModelKind::ThreeMf) {
        return None;
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let entry = zip.by_name("Dutchman/plate.json").ok()?;
    if entry.size() > 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    entry.take(1025).read_to_end(&mut bytes).ok()?;
    let mut marker: Marker = serde_json::from_slice(&bytes).ok()?;
    if !(1..=super::MAX_PARTS).contains(&marker.parts) {
        return None;
    }
    if !marker
        .brim_width
        .is_some_and(|v| v.is_finite() && (0.0..=1000.0).contains(&v))
        || marker.brim_width_source.is_none()
    {
        marker.brim_width = None;
        marker.brim_width_source = None;
    }
    Some(marker)
}
