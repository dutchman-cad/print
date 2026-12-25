//! Whether a slicer sliced every part of a 3MF.
//!
//! PrusaSlicer 2.9.8 leaves out a part that lies off the bed, and OrcaSlicer 2.0.0 one that fits on
//! no plate. Both report success and say nothing. PrusaSlicer also keeps a 3MF's parts where the
//! file has them, and a CAD program knows nothing about the bed. So Print asks PrusaSlicer for the
//! bed and its own count of the parts, puts such a model in the middle of the bed, and compares the
//! count with the parts named in the G-code. OrcaSlicer's sliced 3MF has both numbers.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The file that PrusaSlicer writes its settings to, for the shape of the bed.
pub(super) const SETTINGS: &str = "slicer-settings.ini";
const MAX_SETTINGS: u64 = 4 << 20;
/// How much of the part list is kept. One part takes about 300 bytes.
pub(super) const MAX_LIST: usize = 1 << 20;
/// The longest line read as one. The outlines of all parts are on a single line.
const MAX_LINE: u64 = 16 << 20;

pub(super) const MODEL: &str = "3D/3dmodel.model";
pub(super) const MAX_MODEL: u64 = 512 << 20;
/// OrcaSlicer's list of the parts on each plate.
const PLATES: &str = "Metadata/slice_info.config";
/// Longest tag that is read as one. Those that count here are far shorter.
const MAX_TAG: u64 = 64 << 10;

/// Added to the estimate when Print moved the model.
pub(super) fn centered_note() -> String {
    "The model was put in the middle of the bed.".into()
}

fn not_compared_note() -> String {
    "Print could not check that every part of the model is in the sliced file.".into()
}

/// Whether a slicer saved this 3MF, so that its parts are where a person put them. Slicers keep
/// their settings beside the model. A file that cannot be read is not moved either.
pub(super) fn placed(input: &Path) -> bool {
    super::output::open_zip(input).map_or(true, |zip| {
        zip.file_names().flatten().any(|name| {
            name == "Dutchman/plate.json"
                || name.starts_with("Cura/")
                || (name.starts_with("Metadata/") && name.ends_with(".config"))
        })
    })
}

/// The parts in PrusaSlicer's `--info` output, which has one block for each, also for each copy
/// and each part of an assembly. Nothing when the list is empty or its start was dropped.
fn listed(info: &[u8]) -> Option<usize> {
    if info.len() >= MAX_LIST {
        return None;
    }
    let count = String::from_utf8_lossy(info)
        .lines()
        .filter(|line| line.starts_with("size_x = "))
        .count();
    (count > 0).then_some(count)
}

/// How many parts PrusaSlicer should print, from its `--info` output. That counts the parts which
/// the file says not to print too.
pub(super) fn wanted(info: &[u8], input: &Path) -> Option<usize> {
    let all = listed(info)?;
    let items = model_items(input).unwrap_or_default();
    if items.skipped == 0 {
        // Each item is at least one part, also if the slicer dropped it while reading.
        return Some(all.max(items.printed));
    }
    // An assembly is one item but several parts, so then the number to take off is not known.
    if items.components {
        return None;
    }
    all.checked_sub(items.skipped)
}

/// How many parts OrcaSlicer should print and how many are on its plates, from its sliced 3MF. The
/// model itself counts too, for a part that was dropped while reading it.
pub(super) fn plated(input: &Path, archive: &Path) -> (Option<usize>, Option<usize>) {
    let given = model_items(input).map_or(0, |items| items.printed);
    let wanted = model_items(archive).map(|items| items.printed.max(given));
    let printed = super::output::open_zip(archive).ok().and_then(|mut zip| {
        let list = zip.by_name(PLATES).ok()?;
        let mut count = 0usize;
        tags(list.take(MAX_LINE), |tag| {
            if named(tag, b"object") && has(tag, "identify_id") && !is(tag, "skipped", "true") {
                count = count.saturating_add(1);
            }
        })?;
        Some(count)
    });
    (wanted, printed)
}

#[derive(Debug, Default, PartialEq)]
struct Items {
    printed: usize,
    /// Items with `printable="0"`, which slicers write for a part that is switched off.
    skipped: usize,
    components: bool,
}

fn model_items(archive: &Path) -> Option<Items> {
    let mut zip = super::output::open_zip(archive).ok()?;
    let model = zip.by_name(MODEL).ok()?;
    items(model.take(MAX_MODEL))
}

fn items(model: impl Read) -> Option<Items> {
    let mut items = Items::default();
    tags(model, |tag| {
        if named(tag, b"component") {
            items.components = true;
        } else if named(tag, b"item") {
            let count = if is(tag, "printable", "0") {
                &mut items.skipped
            } else {
                &mut items.printed
            };
            *count = count.saturating_add(1);
        }
    })?;
    Some(items)
}

/// Calls `each` with the inside of every tag. Nothing if the text cannot be read.
pub(super) fn tags(text: impl Read, mut each: impl FnMut(&[u8])) -> Option<()> {
    let mut reader = BufReader::new(text);
    let mut piece = Vec::new();
    let mut comment = false;
    loop {
        piece.clear();
        let mut part = (&mut reader).take(MAX_TAG);
        if part.read_until(b'>', &mut piece).ok()? == 0 {
            return Some(());
        }
        let Some(inside) = piece.strip_suffix(b">") else {
            continue;
        };
        // A comment may hold whole tags. It ends at the first `-->`.
        comment = comment || inside.windows(4).any(|four| four == b"<!--");
        if comment {
            comment = !inside.ends_with(b"--");
            continue;
        }
        if let Some(tag) = inside.rsplit(|byte| *byte == b'<').next() {
            each(tag);
        }
    }
}

pub(super) fn named(tag: &[u8], name: &[u8]) -> bool {
    tag.strip_prefix(name).is_some_and(|rest| {
        rest.first()
            .is_none_or(|byte| byte.is_ascii_whitespace() || *byte == b'/')
    })
}

fn has(tag: &[u8], name: &str) -> bool {
    String::from_utf8_lossy(tag)
        .split_ascii_whitespace()
        .any(|word| word.split('=').next() == Some(name))
}

pub(super) fn is(tag: &[u8], name: &str, value: &str) -> bool {
    String::from_utf8_lossy(tag)
        .split_ascii_whitespace()
        .map(|word| word.trim_end_matches('/'))
        .any(|word| word == format!("{name}=\"{value}\"") || word == format!("{name}='{value}'"))
}

/// Compares the parts of a model with those in the sliced file. Returns what the person should
/// know. A slicer's own project can have parts off the bed on purpose, so losing some of them is
/// not refused there.
pub(super) fn compare(
    slicer: &str,
    wanted: Option<usize>,
    printed: Option<usize>,
    placed: bool,
) -> Result<Option<String>, String> {
    let (Some(wanted), Some(printed)) = (wanted.filter(|count| *count > 0), printed) else {
        return Ok(Some(not_compared_note()));
    };
    let Some(missing) = wanted.checked_sub(printed) else {
        return Ok(Some(not_compared_note()));
    };
    if missing == 0 {
        return Ok(None);
    }
    let what = format!("{slicer} left out {missing} of {wanted} parts");
    if placed && printed > 0 {
        let because = if missing == 1 { "it is" } else { "they are" };
        let others = if printed == 1 { "part is" } else { "parts are" };
        return Ok(Some(format!(
            "{what}, perhaps because {because} not on the bed in this project. Only the other {others} printed."
        )));
    }
    Err(format!("{what}. {}", super::failure::LEFT_OUT))
}

/// The middle of the bed in settings that PrusaSlicer saved, as `--center` takes it.
pub(super) fn center(settings: &Path) -> Option<String> {
    let mut text = String::new();
    File::open(settings)
        .ok()?
        .take(MAX_SETTINGS)
        .read_to_string(&mut text)
        .ok()?;
    middle(
        text.lines()
            .find_map(|line| line.strip_prefix("bed_shape = "))?,
    )
}

/// The middle of the box around bed corners such as `0x0,180x0,180x180,0x180`.
fn middle(corners: &str) -> Option<String> {
    let mut bounds: Option<[f64; 4]> = None;
    for corner in corners.split(',') {
        let (x, y) = corner.trim().split_once('x')?;
        let (x, y): (f64, f64) = (x.parse().ok()?, y.parse().ok()?);
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let [left, right, front, back] = bounds.unwrap_or([x, x, y, y]);
        bounds = Some([left.min(x), right.max(x), front.min(y), back.max(y)]);
    }
    let [left, right, front, back] = bounds?;
    (right > left && back > front).then(|| {
        // The slicer reads a plain decimal number, and a hundredth of a millimeter is enough.
        format!("{:.2},{:.2}", (left + right) / 2.0, (front + back) / 2.0)
    })
}

/// What a whole G-code file says about itself outside its first and last part.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Counts {
    /// Its layer changes. PrusaSlicer and OrcaSlicer mark each with a comment.
    pub(super) layers: Option<u64>,
    /// The parts it prints, from PrusaSlicer's list of them.
    pub(super) parts: Option<usize>,
}

pub(super) fn counts(gcode: impl Read) -> std::io::Result<Counts> {
    let mut reader = BufReader::new(gcode);
    let mut counts = Counts::default();
    let mut layers = 0u64;
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.trim_ascii() == b";LAYER_CHANGE" {
            layers = layers.saturating_add(1);
        } else if let Some(list) = line.strip_prefix(b"; objects_info = ") {
            counts.parts = serde_json::from_slice::<serde_json::Value>(list)
                .ok()
                .and_then(|list| Some(list.get("objects")?.as_array()?.len()));
        }
    }
    counts.layers = (layers > 0).then_some(layers);
    Ok(counts)
}

/// `counts` of a file that was read before, from its start.
pub(super) fn counts_again(mut gcode: impl Read + Seek) -> std::io::Result<Counts> {
    gcode.seek(SeekFrom::Start(0))?;
    counts(gcode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_square_and_round_beds() {
        for (corners, expected) in [
            ("0x0,180x0,180x180,0x180", Some("90.00,90.00")),
            ("-5x-3, 245x-3, 245x207, -5x207", Some("120.00,102.00")),
            // A delta's bed has its middle at 0, 0.
            ("100x0,0x100,-100x0,0x-100", Some("0.00,0.00")),
            ("", None),
            ("0x0", None),
            ("0x0,0x180", None),
            ("0x0,NaNx1", None),
            ("0x0,infx1", None),
            ("0,0", None),
        ] {
            assert_eq!(middle(corners).as_deref(), expected, "{corners}");
        }
    }

    #[test]
    fn layers_and_parts_are_counted_through_the_whole_file() {
        let text =
            b"; printer_model = Example\n;LAYER_CHANGE\nG1 X1\n;LAYER_CHANGE\r\n;LAYER_CHANGED\n\
            ; objects_info = {\"objects\":[{\"name\":\"A\"},{\"name\":\"objects\"}]}\n; end";
        let expected = Counts {
            layers: Some(2),
            parts: Some(2),
        };
        assert_eq!(counts(&text[..]).unwrap(), expected);
        let mut cursor = std::io::Cursor::new(text);
        cursor.set_position(20);
        assert_eq!(counts_again(cursor).unwrap(), expected);
        for text in ["", "G1 X1\n", "; objects_info = {\"objects\":[{\"na"] {
            assert_eq!(
                counts(text.as_bytes()).unwrap(),
                Counts::default(),
                "{text}"
            );
        }
    }

    #[test]
    fn each_part_in_the_list_counts() {
        let block = "[a.3mf]\nsize_x = 20.000000\nsize_y = 20.000000\nnumber_of_parts =  1\n";
        assert_eq!(listed(block.repeat(3).as_bytes()), Some(3));
        assert_eq!(listed(b"another wording"), None);
        // Only the end of a longer list is kept, so its count would be too low.
        assert_eq!(listed(block.repeat(20_000).as_bytes()), None);
    }

    #[test]
    fn parts_that_are_switched_off_are_not_expected() {
        let text = "<?xml version=\"1.0\"?><model><!-- <item/> <item printable=\"0\"/> --><!--a--><object id=\"1\"/><build>\
            <item objectid=\"1\"/><item objectid=\"1\" printable=\"1\" />\
            <item objectid=\"1\" printable=\"0\"/><itemized/></build></model>";
        let read = items(text.as_bytes()).unwrap();
        assert_eq!((read.printed, read.skipped), (2, 1), "{read:?}");
        assert!(!read.components);
        let assembly = "<components><component objectid=\"1\"/></components>";
        assert!(items(assembly.as_bytes()).unwrap().components);
        assert!(!items(&b"<components></components>"[..]).unwrap().components);
    }

    #[test]
    fn a_doubt_is_a_note_and_a_lost_part_is_refused() {
        for (wanted, printed) in [
            (None, Some(1)),
            (Some(0), Some(0)),
            (Some(1), None),
            (Some(1), Some(2)),
        ] {
            for placed in [false, true] {
                let note = compare("Example", wanted, printed, placed).unwrap();
                assert_eq!(note, Some(not_compared_note()));
            }
        }
        assert_eq!(compare("Example", Some(2), Some(2), false), Ok(None));
        let refused = compare("Example", Some(3), Some(1), false).unwrap_err();
        assert!(
            refused.starts_with("Example left out 2 of 3 parts. "),
            "{refused}"
        );
        let note = compare("Example", Some(3), Some(1), true).unwrap().unwrap();
        assert_eq!(note, "Example left out 2 of 3 parts, perhaps because they are not on the bed in this project. Only the other part is printed.");
        let note = compare("Example", Some(3), Some(2), true).unwrap().unwrap();
        assert_eq!(note, "Example left out 1 of 3 parts, perhaps because it is not on the bed in this project. Only the other parts are printed.");
        // Nothing would be printed at all.
        assert!(compare("Example", Some(3), Some(0), true).is_err());
    }
}
