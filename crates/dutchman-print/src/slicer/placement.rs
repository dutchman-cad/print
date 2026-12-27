//! Where the separate objects of a 3MF start, for the estimate. A CAD program can write each body
//! as an object of its own, so a body that stands on another reaches the slicer as an object in
//! the air. Only heights are read, and whatever cannot be read exactly gives no note.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::Path;

const MODEL: &str = "3D/3dmodel.model";
const MAX_MODEL: u64 = 512 << 20;
/// Longest tag or comment. Coordinates and names are far shorter.
const MAX_TAG: usize = 64 << 10;
const MAX_OBJECTS: usize = 10_000;
/// The longest name shown, in characters.
const MAX_NAME: usize = 60;
/// Smaller steps are rounding, not a gap, in millimetres.
const STEP: f64 = 0.05;

/// The lowest and highest point of an object, in the file's unit.
type Heights = (f64, f64);

struct Object {
    name: String,
    heights: Option<Heights>,
}

struct Item {
    name: String,
    low: f64,
}

/// What the estimate says about objects that start above the lowest one.
pub(super) fn note(path: &Path) -> Option<String> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let model = zip.by_name(MODEL).ok()?;
    if model.size() > MAX_MODEL {
        return None;
    }
    let model = std::io::Read::take(model, MAX_MODEL);
    sentence(&items(std::io::BufReader::with_capacity(64 << 10, model))?)
}

fn sentence(items: &[Item]) -> Option<String> {
    let lowest = items.iter().map(|item| item.low).reduce(f64::min)?;
    let gap = |item: &Item| item.low - lowest;
    let mut raised = items.iter().filter(|item| gap(item) > STEP);
    let mut highest = raised.next()?;
    let mut others = 0usize;
    for item in raised {
        others = others.saturating_add(1);
        if gap(item) > gap(highest) {
            highest = item;
        }
    }
    let name: String = crate::sliced_model::plain(&highest.name)
        .chars()
        .take(MAX_NAME)
        .collect();
    let name = if name.is_empty() {
        "An object without a name".into()
    } else {
        format!("Object {}", crate::sliced_model::quoted(name))
    };
    let others = match others {
        0 => String::new(),
        1 => ", and 1 more object starts above it too".into(),
        count => format!(", and {count} more objects start above it too"),
    };
    let tenths = (gap(highest) * 10.0).round() / 10.0;
    Some(format!(
        "{name} starts {tenths} mm above the lowest object in this 3MF{others}. The slicer places each object on its own, so it may move them apart, set them on the bed, or print them in the air. If they belong together, join them in the CAD program, or export them as one object with parts."
    ))
}

/// The objects to print with their lowest points in millimetres, or nothing when any part of the
/// model cannot be read exactly.
fn items(mut reader: impl BufRead) -> Option<Vec<Item>> {
    let mut unit = 1.0;
    let mut objects: HashMap<u32, Object> = HashMap::new();
    let mut open: Option<(u32, Object)> = None;
    let mut items = Vec::new();
    let mut tag = Vec::new();
    let mut complete = false;
    while next_tag(&mut reader, &mut tag)? {
        let (element, attributes) = split(&tag);
        match element {
            // By far the most common, so first and without a check for UTF-8.
            b"vertex" => {
                let z = number(attribute(attributes, b"z")?)?;
                widen(&mut open.as_mut()?.1.heights, (z, z));
            }
            b"model" => {
                unit = match attribute(attributes, b"unit") {
                    None | Some(b"millimeter") => 1.0,
                    Some(b"micron") => 0.001,
                    Some(b"centimeter") => 10.0,
                    Some(b"inch") => 25.4,
                    Some(b"foot") => 304.8,
                    Some(b"meter") => 1000.0,
                    Some(_) => return None,
                };
            }
            b"object" => {
                let object = Object {
                    name: attribute(attributes, b"name").map_or_else(String::new, unescape),
                    heights: None,
                };
                open = Some((id(attributes, b"id")?, object));
            }
            b"component" => {
                let heights = placed(attributes, &objects)?.1;
                widen(&mut open.as_mut()?.1.heights, heights);
            }
            b"/object" => {
                let (id, object) = open.take()?;
                if objects.len() >= MAX_OBJECTS || objects.insert(id, object).is_some() {
                    return None;
                }
            }
            b"item" => {
                if attribute(attributes, b"printable").is_some_and(|value| value == b"0") {
                    continue;
                }
                let (object, heights) = placed(attributes, &objects)?;
                if items.len() >= MAX_OBJECTS {
                    return None;
                }
                items.push(Item {
                    name: object.name.clone(),
                    low: heights.0 * unit,
                });
            }
            b"/model" => complete = true,
            _ => {}
        }
    }
    complete.then_some(items)
}

fn widen(heights: &mut Option<Heights>, (low, high): Heights) {
    let (a, b) = heights.unwrap_or((low, high));
    *heights = Some((a.min(low), b.max(high)));
}

/// The object that a component or build item names, and its heights where it is placed. A model
/// refers only to objects before it. One in another file of the 3MF is not followed.
fn placed<'a>(
    attributes: &[u8],
    objects: &'a HashMap<u32, Object>,
) -> Option<(&'a Object, Heights)> {
    if attribute(attributes, b"path").is_some() {
        return None;
    }
    let object = objects.get(&id(attributes, b"objectid")?)?;
    let (low, high) = object.heights?;
    let Some(transform) = attribute(attributes, b"transform") else {
        return Some((object, (low, high)));
    };
    let mut values = [0.0; 12];
    let mut words = transform
        .split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty());
    for value in &mut values {
        *value = number(words.next()?)?;
    }
    // The third column makes the height. With a tilt it would need every corner, so no note.
    let [_, _, x, _, _, y, _, _, scale, _, _, up] = values;
    if words.next().is_some() || x.abs() > 1e-9 || y.abs() > 1e-9 {
        return None;
    }
    let (a, b) = (low * scale + up, high * scale + up);
    (a.is_finite() && b.is_finite()).then_some((object, (a.min(b), a.max(b))))
}

fn id(attributes: &[u8], name: &[u8]) -> Option<u32> {
    std::str::from_utf8(attribute(attributes, name)?)
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn number(text: &[u8]) -> Option<f64> {
    let value: f64 = std::str::from_utf8(text).ok()?.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

/// Reads the next tag, without its angle brackets. `Some(false)` is the end of the file; `None`
/// is a file that cannot be read.
pub(crate) fn next_tag(reader: &mut impl BufRead, tag: &mut Vec<u8>) -> Option<bool> {
    tag.clear();
    loop {
        let bytes = reader.fill_buf().ok()?;
        if bytes.is_empty() {
            return Some(false);
        }
        let found = bytes.iter().position(|byte| *byte == b'<');
        let used = found.map_or(bytes.len(), |at| at.saturating_add(1));
        reader.consume(used);
        if found.is_some() {
            break;
        }
    }
    let mut quote = None;
    loop {
        let bytes = reader.fill_buf().ok()?;
        if bytes.is_empty() {
            return None;
        }
        let mut used = 0usize;
        let mut ended = false;
        for &byte in bytes {
            used = used.saturating_add(1);
            // Quotes do not count in a comment or literal text, which have their own endings.
            let ending: Option<&[u8]> = if tag.starts_with(b"!--") {
                Some(b"--")
            } else if tag.starts_with(b"![CDATA[") {
                Some(b"]]")
            } else {
                None
            };
            ended = byte == b'>'
                && match ending {
                    Some(ending) => tag.ends_with(ending),
                    None => quote.is_none(),
                };
            if ended {
                break;
            }
            if ending.is_none() && matches!(byte, b'"' | b'\'') {
                match quote {
                    None => quote = Some(byte),
                    Some(open) if open == byte => quote = None,
                    Some(_) => {}
                }
            }
            if tag.len() >= MAX_TAG {
                return None;
            }
            tag.push(byte);
        }
        reader.consume(used);
        if ended {
            return Some(true);
        }
    }
}

/// The element name of a tag, and the rest.
fn split(tag: &[u8]) -> (&[u8], &[u8]) {
    let end = tag
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(tag.len());
    let (name, rest) = tag.split_at_checked(end).unwrap_or((tag, &[]));
    (name.strip_suffix(b"/").unwrap_or(name), rest)
}

/// The value of an attribute, also when its name has a namespace prefix.
fn attribute<'a>(mut rest: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    loop {
        let equals = rest.iter().position(|byte| *byte == b'=')?;
        let (key, value) = rest.split_at_checked(equals)?;
        let value = value.get(1..)?.trim_ascii_start();
        let quote = *value.first().filter(|byte| matches!(byte, b'"' | b'\''))?;
        let value = value.get(1..)?;
        let end = value.iter().position(|byte| *byte == quote)?;
        let key = key.trim_ascii();
        if key.rsplit(|byte| *byte == b':').next() == Some(name) {
            return value.get(..end);
        }
        rest = value.get(end.saturating_add(1)..)?;
    }
}

/// Text with the characters that XML writes as `&name;` or `&#number;`.
pub(crate) fn unescape(bytes: &[u8]) -> String {
    // Far more than is shown.
    let bytes = bytes.get(..1024).unwrap_or(bytes);
    let text = String::from_utf8_lossy(bytes);
    let mut rest: &str = &text;
    let mut plain = String::new();
    while let Some((before, after)) = rest.split_once('&') {
        plain.push_str(before);
        let known = after.split_once(';').and_then(|(name, after)| {
            let found = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((found, after))
        });
        if let Some((found, after)) = known {
            plain.push(found);
            rest = after;
        } else {
            plain.push('&');
            rest = after;
        }
    }
    plain.push_str(rest);
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model whose objects have these names and lowest points and are each 10 high.
    fn model(unit: &str, objects: &[(&str, f64)], build: &str) -> String {
        let mut text = format!("<?xml version=\"1.0\"?>\n<!-- a 'comment > <item/> -->\n<model{unit}>\n<metadata name=\"Application\">SolidCraft</metadata><resources>");
        for (index, (name, low)) in objects.iter().enumerate() {
            let (id, high) = (index + 2, low + 10.0);
            text += &format!("<object id=\"{id}\" type=\"model\" name=\"{name}\"><mesh><vertices><vertex x=\"0\" y=\"0\" z=\"{low}\"/>\n<vertex x=\"5\" y=\"0\" z='{high}' /></vertices><triangles><triangle v1=\"0\" v2=\"1\" v3=\"1\"/></triangles></mesh></object>");
        }
        text + "</resources><build>" + build + "</build></model>"
    }

    fn read(text: &str) -> Option<String> {
        // A small buffer, so that tags cross its end.
        items(std::io::BufReader::with_capacity(7, text.as_bytes()))
            .and_then(|items| sentence(&items))
    }

    const TWO: &str = "<item objectid=\"2\"/><item objectid=\"3\"/>";

    #[test]
    fn a_body_that_stands_on_another_is_named_with_its_height() {
        let note = read(&model("", &[("Base", 0.0), ("Post", 10.0)], TWO)).unwrap();
        assert!(
            note.starts_with(
                "Object \"Post\" starts 10 mm above the lowest object in this 3MF. The slicer"
            ),
            "{note}"
        );
        // Below the bed, only the difference counts.
        let note = read(&model("", &[("Post", -2.75), ("Base", -20.0)], TWO)).unwrap();
        assert!(note.starts_with("Object \"Post\" starts 17.3 mm"), "{note}");
        let three = format!("{TWO}<item objectid=\"4\"/>");
        let objects = [("Base", 0.0), ("Cap", 30.0), ("Post", 10.0)];
        let note = read(&model("", &objects, &three)).unwrap();
        assert!(
            note.starts_with("Object \"Cap\" starts 30 mm above the lowest object in this 3MF, and 1 more object starts above it too."),
            "{note}"
        );
    }

    #[test]
    fn heights_follow_the_unit_the_transform_and_the_components() {
        for (unit, height) in [
            ("millimeter", "2 mm"),
            ("inch", "50.8 mm"),
            ("centimeter", "20 mm"),
            ("meter", "2000 mm"),
        ] {
            let unit = format!(" unit=\"{unit}\"");
            let note = read(&model(&unit, &[("A", 0.0), ("B", 2.0)], TWO)).unwrap();
            assert!(note.contains(&format!("starts {height} above")), "{note}");
        }
        let turned =
            "<item objectid=\"2\"/><item objectid=\"3\" transform=\"0 1 0 -1 0 0 0 0 1 9 9 -10\"/>";
        let objects = [("Base", 0.0), ("Post", 10.0)];
        assert_eq!(read(&model("", &objects, turned)), None);
        let flipped =
            "<item objectid=\"2\"/><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 -1 0 0 25\"/>";
        let note = read(&model("", &objects, flipped)).unwrap();
        assert!(note.contains("starts 5 mm above"), "{note}");
        // As one object with parts, nothing stands apart.
        let parts = "</build><object id=\"9\" name=\"Both\"><components><component objectid=\"2\"/><component objectid=\"3\"/></components></object><build><item objectid=\"9\"/>";
        assert_eq!(read(&model("", &objects, parts)), None);
        let raised =
            format!("{parts}<item objectid=\"9\" transform=\"1 0 0 0 1 0 0 0 1 0 0 40\"/>");
        let note = read(&model("", &objects, &raised)).unwrap();
        assert!(note.contains("\"Both\" starts 40 mm"), "{note}");
    }

    #[test]
    fn nothing_is_said_when_nothing_is_raised_or_the_heights_are_not_certain() {
        let objects = [("Base", 0.0), ("Post", 10.0)];
        for build in [
            "",
            "<item objectid=\"3\"/>",
            "<item objectid=\"2\"/><item objectid=\"3\" printable=\"0\"/>",
            // A tilt, a wrong transform, an unknown object, and another file of the 3MF.
            "<item objectid=\"2\"/><item objectid=\"3\" transform=\"1 0 0.5 0 1 0 0 0 1 0 0 0\"/>",
            "<item objectid=\"2\"/><item objectid=\"3\" transform=\"1 0 0\"/>",
            "<item objectid=\"2\"/><item objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 nan 0 0 0\"/>",
            "<item objectid=\"2\"/><item objectid=\"3\"/><item objectid=\"7\"/>",
            "<item objectid=\"2\"/><item objectid=\"3\" p:path=\"/3D/other.model\"/>",
        ] {
            assert_eq!(read(&model("", &objects, build)), None, "{build}");
        }
        assert_eq!(read(&model("", &[("A", 0.0), ("B", 0.04)], TWO)), None);
        assert_eq!(read(&model(" unit=\"cubit\"", &objects, TWO)), None);
        let whole = model("", &objects, TWO);
        for end in 0..whole.len() - 1 {
            if let Some(cut) = whole.get(..end) {
                assert_eq!(read(cut), None, "cut at {end}");
            }
        }
        let long = format!("<{}>", "a".repeat(MAX_TAG + 1));
        assert_eq!(read(&(long + &whole)), None);
        for bad in ["<", "<vertex z=\"1\"/></model>", "<item/>", "</object>"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_are_shown_without_their_escapes_and_cannot_close_their_quotes() {
        let name = "Halter &quot;Gr&#xF6;&#223;e&quot; 1/2 &amp; &lt;A&gt; &odd; &";
        let note = read(&model("", &[("", 0.0), (name, 1.0)], TWO)).unwrap();
        assert!(
            note.starts_with("Object \"Halter Größe 1/2 & <A> &odd; &\" starts 1 mm"),
            "{note}"
        );
        let note = read(&model("", &[("", 0.0), ("", 1.0)], TWO)).unwrap();
        assert!(
            note.starts_with("An object without a name starts"),
            "{note}"
        );
        let long = "n".repeat(500);
        let note = read(&model("", &[("", 0.0), (&long, 1.0)], TWO)).unwrap();
        assert!(
            note.contains(&format!("\"{}\"", "n".repeat(MAX_NAME))),
            "{note}"
        );
        assert!(note.len() < 500, "{note}");
    }
}
