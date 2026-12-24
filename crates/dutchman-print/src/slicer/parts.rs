//! Whether PrusaSlicer slices every part of a 3MF.
//!
//! PrusaSlicer 2.9.8 leaves out a part that lies off the bed, reports success, and says nothing.
//! It also keeps a 3MF's parts where the file has them, and a CAD program knows nothing about the
//! bed. So Print asks PrusaSlicer for the bed and its own count of the parts, puts such a model in
//! the middle of the bed, and compares the count with the parts named in the G-code.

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

/// Whether a slicer saved this 3MF, so that its parts are where a person put them. Slicers keep
/// their settings beside the model.
pub(super) fn placed(input: &Path) -> bool {
    super::output::open_zip(input).is_ok_and(|zip| {
        zip.file_names()
            .flatten()
            .any(|name| name.starts_with("Metadata/") && name.ends_with(".config"))
    })
}

/// The parts in PrusaSlicer's `--info` output, which has one block for each.
pub(super) fn listed(info: &[u8]) -> usize {
    String::from_utf8_lossy(info)
        .lines()
        .filter(|line| line.starts_with("size_x = "))
        .count()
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
        assert_eq!(listed(block.repeat(3).as_bytes()), 3);
        assert_eq!(listed(b""), 0);
    }
}
