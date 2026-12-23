//! Bounded output reads and slicer estimate comments.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use base64::Engine as _;

use super::{OutputKind, Prepared};
use crate::backend::Estimate;

const REGION: u64 = 256 << 10;
const MAX_GCODE: u64 = 512 << 20;
const MAX_PNG: u64 = 4 << 20;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

type Result<T> = std::result::Result<T, String>;

pub(super) fn finish(
    input: &Path,
    gcode: &Path,
    archive: &Path,
    kind: OutputKind,
    orca: bool,
) -> Result<Prepared> {
    finish_plate(input, gcode, archive, kind, orca, 1)
}

/// As `finish`, with the plate to read from an archive. Fresh slicer output is always plate 1.
fn finish_plate(
    input: &Path,
    gcode: &Path,
    archive: &Path,
    kind: OutputKind,
    orca: bool,
    number: u32,
) -> Result<Prepared> {
    let folder = input.parent().ok_or("Cannot locate job folder.")?;
    let preview = folder.join("preview.png");
    let mut have_preview = false;
    if orca {
        let mut zip = open_zip(archive)?;
        {
            let name = format!("Metadata/plate_{number}.gcode");
            let plate = zip
                .by_name(&name)
                .map_err(|_| format!("Slicer 3MF has no {name}."))?;
            copy_bounded(plate, gcode, MAX_GCODE)?;
        }
        // Preview metadata is optional. Check the declared size before decompression,
        // and cap actual output independently (ZIP sizes are untrusted).
        if let Ok(png) = zip.by_name(&format!("Metadata/plate_{number}.png")) {
            if png.size() <= MAX_PNG {
                have_preview = copy_bounded(png, &preview, MAX_PNG).is_ok()
                    && png_file(&preview).unwrap_or(false);
            }
        };
    }
    let regions = comment_regions(gcode)?;
    let mut estimate = parse(&regions);
    if !have_preview {
        if let Some(png) = thumbnail(&regions) {
            have_preview = std::fs::write(&preview, png).is_ok();
        }
    }
    if have_preview {
        estimate.preview = Some(preview.clone());
    }
    if !orca && kind == OutputKind::ThreeMf {
        let mut source = open_zip(input)?;
        let mut dest = zip::ZipWriter::new(File::create(archive).map_err(io_error)?);
        for index in 0..source.len() {
            let entry = source.by_index(index).map_err(zip_error)?;
            if matches!(
                entry.name().map_err(zip_error)?.as_ref(),
                "Metadata/plate_1.gcode" | "Metadata/plate_1.png"
            ) {
                continue;
            }
            dest.raw_copy_file(entry).map_err(zip_error)?;
        }
        for (name, path) in [
            ("Metadata/plate_1.gcode", Some(gcode)),
            ("Metadata/plate_1.png", estimate.preview.as_deref()),
        ] {
            if let Some(path) = path {
                dest.start_file(name, zip::write::SimpleFileOptions::default())
                    .map_err(zip_error)?;
                std::io::copy(&mut File::open(path).map_err(io_error)?, &mut dest)
                    .map_err(io_error)?;
            }
        }
        dest.finish().map_err(zip_error)?;
    }
    Ok(Prepared {
        path: if kind == OutputKind::Gcode {
            gcode.into()
        } else {
            archive.into()
        },
        estimate,
        plate: number,
    })
}

/// Reads a file that was sliced elsewhere exactly as `finish` reads fresh slicer output, and
/// notes what Print did not check. `model` is the printer's configured model.
pub(crate) fn sliced(
    input: &Path,
    kind: OutputKind,
    model: &str,
    plate: u32,
    plate_note: &str,
) -> Result<Prepared> {
    let folder = input.parent().ok_or("Cannot locate job folder.")?;
    // Text G-code is printed from the kept file. A 3MF's plate is extracted beside it.
    let extracted = folder.join("sliced.gcode");
    let gcode = if kind == OutputKind::Gcode {
        input
    } else {
        &extracted
    };
    let orca = kind == OutputKind::ThreeMf;
    let mut prepared = finish_plate(input, gcode, input, kind, orca, plate)?;
    let regions = comment_regions(gcode)?;
    mark_sliced(&mut prepared.estimate, &regions, kind, model, plate_note);
    Ok(prepared)
}

/// Reads a `.bgcode` file as `sliced` reads text G-code, from the text it unpacks to. The file
/// that is kept and sent stays the original.
pub(crate) fn sliced_binary(input: &Path, model: &str) -> Result<Prepared> {
    let folder = input.parent().ok_or("Cannot locate job folder.")?;
    let bytes = crate::upload::read_binary(input).map_err(|error| error.message)?;
    let decoded = crate::upload::decode_binary(&bytes)?;
    let size = decoded.text.len() as u64;
    let regions = regions(std::io::Cursor::new(decoded.text), size)?;
    let mut estimate = parse(&regions);
    mark_sliced(&mut estimate, &regions, OutputKind::Gcode, model, "");
    if let Some(png) = decoded.preview {
        let preview = folder.join("preview.png");
        if std::fs::write(&preview, png).is_ok() {
            estimate.preview = Some(preview);
        }
    }
    Ok(Prepared {
        path: input.into(),
        estimate,
        plate: 1,
    })
}

/// Notes on the estimate that the file was sliced elsewhere, and the model it names.
fn mark_sliced(
    estimate: &mut Estimate,
    regions: &str,
    kind: OutputKind,
    model: &str,
    plate_note: &str,
) {
    let named = printer_model(regions);
    estimate.sliced = true;
    estimate.note = Some(sliced_note(kind, named.as_deref(), model) + plate_note);
}

fn sliced_note(kind: OutputKind, named: Option<&str>, model: &str) -> String {
    let mut note = String::from("This file was sliced elsewhere. Print did not choose its settings and has not compared it with this printer's ");
    note.push_str(if kind == OutputKind::Gcode {
        "model, build volume, or material."
    } else {
        // Material names are compared with the loaded filament before a Bambu Start.
        "model or build volume. Its material is compared with the loaded filament only before Start."
    });
    if let Some(named) = named {
        note.push_str(&format!(
            " The file names the printer model '{named}'; this printer is configured as '{}'.",
            crate::terminal_line(model)
        ));
    }
    note
}

/// The printer model named in slicer comments, as plain text of at most 128 characters.
fn printer_model(text: &str) -> Option<String> {
    comments(text)
        .filter(|(key, _)| matches!(*key, "printer_model" | "TARGET_MACHINE.NAME"))
        .map(|(_, value)| {
            crate::terminal_line(value.trim_matches('"'))
                .trim()
                .chars()
                // Comments may hold any text, also characters that hide or reorder it.
                .filter(|c| !crate::find::invisible(*c))
                .take(128)
                .collect::<String>()
        })
        .find(|value| !value.is_empty())
}

/// The plates a 3MF holds G-code for. Empty for a project that still needs slicing.
pub(crate) fn sliced_plates(path: &Path) -> Result<std::collections::BTreeSet<u32>> {
    let zip = open_zip(path)?;
    let plates = zip
        .file_names()
        .flatten()
        .filter_map(|name| plate_number(&name))
        .collect();
    Ok(plates)
}

fn plate_number(name: &str) -> Option<u32> {
    let digits = name
        .strip_prefix("Metadata/plate_")?
        .strip_suffix(".gcode")?;
    // A sign or a leading zero is not a plate name a slicer writes.
    let number = digits.parse::<u32>().ok()?;
    (number.to_string() == digits).then_some(number)
}

fn io_error(error: std::io::Error) -> String {
    format!("Cannot read or save slicer output: {error}")
}
fn zip_error(error: zip::result::ZipError) -> String {
    format!("Cannot read or save slicer 3MF: {error}")
}
fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>> {
    let file = File::open(path).map_err(io_error)?;
    if file.metadata().map_err(io_error)?.len() > MAX_GCODE {
        return Err("Slicer 3MF exceeds 512 MiB.".into());
    }
    let zip = zip::ZipArchive::new(file).map_err(zip_error)?;
    if zip.len() > 5000 {
        return Err("Slicer 3MF exceeds 5,000 entries.".into());
    }
    Ok(zip)
}
fn copy_bounded(reader: impl Read, path: &Path, limit: u64) -> Result<()> {
    let mut file = File::create(path).map_err(io_error)?;
    let bytes = std::io::copy(&mut reader.take(limit + 1), &mut file).map_err(io_error)?;
    if bytes > limit {
        return Err(format!("Slicer output exceeds {limit} bytes."));
    }
    file.flush().map_err(io_error)
}
fn png_file(path: &Path) -> Result<bool> {
    let mut bytes = [0; 8];
    Ok(File::open(path)
        .map_err(io_error)?
        .read_exact(&mut bytes)
        .is_ok()
        && bytes == PNG)
}
fn comment_regions(path: &Path) -> Result<String> {
    let file = File::open(path).map_err(io_error)?;
    let size = file.metadata().map_err(io_error)?.len();
    regions(file, size)
}

/// The start and the end of G-code of this size, where slicers put their comments.
fn regions(mut file: impl Read + Seek, size: u64) -> Result<String> {
    if size > MAX_GCODE {
        return Err("Slicer G-code exceeds 512 MiB.".into());
    }
    let mut head = Vec::new();
    (&mut file)
        .take(REGION)
        .read_to_end(&mut head)
        .map_err(io_error)?;
    if head.starts_with(b"GCDE") {
        return Err("Slicer wrote binary G-code. Turn binary G-code off.".into());
    }
    let mut text = String::from_utf8_lossy(&head).into_owned();
    if size > REGION {
        // Drop partial boundary lines so truncated values cannot become estimates.
        if let Some(last) = text.rfind('\n') {
            text.truncate(last + 1);
        } else {
            text.clear();
        }
        let start = size.saturating_sub(REGION).max(REGION);
        file.seek(SeekFrom::Start(start.saturating_sub(1)))
            .map_err(io_error)?;
        let mut tail = Vec::new();
        file.take(REGION + 1)
            .read_to_end(&mut tail)
            .map_err(io_error)?;
        let tail = String::from_utf8_lossy(&tail);
        if let Some((_, lines)) = tail.split_once('\n') {
            text.push_str(lines);
        }
    }
    Ok(text)
}

/// The names and values in slicer comments.
fn comments(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|s| s.trim().strip_prefix(';'))
        .flat_map(|s| s.split(';'))
        .filter_map(|line| line.split_once('=').or_else(|| line.split_once(':')))
        .map(|(key, value)| (key.trim(), value.trim()))
}

fn parse(text: &str) -> Estimate {
    let mut estimate = Estimate::default();
    for (key, value) in comments(text) {
        match key {
            "TIME" => estimate.seconds = value.parse().ok(),
            "Filament used" => {
                // Cura reports metres; never interpret cubic-volume units as length.
                estimate.filament_mm = value
                    .strip_suffix('m')
                    .and_then(numbers)
                    .map(|metres| metres * 1000.0)
                    .filter(|mm| mm.is_finite());
            }
            "FLAVOR" => (), // Dialect metadata carries no estimate.
            "estimated printing time (normal mode)"
            | "model printing time"
            | "total estimated time" => {
                // Orca's model time excludes preparation; prefer the total when present.
                if key != "model printing time" || estimate.seconds.is_none() {
                    estimate.seconds = time(value);
                }
            }
            "filament used [mm]" | "total filament length [mm]" => {
                estimate.filament_mm = numbers(value)
            }
            "filament used [g]" | "total filament weight [g]" => {
                estimate.filament_g = numbers(value)
            }
            "total layers count" | "total layer number" | "layer_count" => {
                estimate.layers = value.parse().ok()
            }
            _ => (),
        }
    }
    estimate
}
fn numbers(text: &str) -> Option<f64> {
    let mut total = 0.0;
    for value in text.split(',') {
        let number: f64 = value.trim().parse().ok()?;
        if !number.is_finite() || number < 0.0 {
            return None;
        }
        total += number;
    }
    total.is_finite().then_some(total)
}
fn time(text: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut digits = String::new();
    let mut any = false;
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c.is_whitespace() {
            continue;
        } else {
            let factor = match c {
                'd' => 86400,
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
            total = total.checked_add(digits.parse::<u64>().ok()?.checked_mul(factor)?)?;
            digits.clear();
            any = true;
        }
    }
    (any && digits.is_empty()).then_some(total)
}
fn thumbnail(text: &str) -> Option<Vec<u8>> {
    let mut encoded = String::new();
    let mut active = false;
    for line in text
        .lines()
        .filter_map(|s| s.trim().strip_prefix(';'))
        .map(str::trim)
    {
        if line.starts_with("thumbnail begin ") {
            encoded.clear();
            active = true;
        } else if line == "thumbnail end" && active {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&encoded) {
                if bytes.starts_with(PNG) {
                    return Some(bytes);
                }
            }
            active = false;
        } else if active {
            if encoded.len().saturating_add(line.len()) > (MAX_PNG as usize * 4 / 3 + 4) {
                active = false;
                encoded.clear();
            } else {
                encoded.push_str(line);
            }
        }
    }
    None
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = parse(text);
        let _ = thumbnail(text);
        let _ = printer_model(text);
        let _ = plate_number(text);
    }
    crate::upload::fuzz_gcode(data);
}

/// Exercise archive names, bounded decompression and embedded G-code metadata without files.
#[doc(hidden)]
pub fn fuzz_archive(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(data)) else {
        return;
    };
    if zip.len() > 128 {
        return;
    }
    let mut remaining = 65_536u64;
    for index in 0..zip.len() {
        let Ok(entry) = zip.by_index(index) else {
            continue;
        };
        let _ = entry.enclosed_name();
        let mut bytes = Vec::new();
        if entry.take(remaining).read_to_end(&mut bytes).is_ok() {
            remaining = remaining.saturating_sub(bytes.len() as u64);
            fuzz_parse(&bytes);
        }
        if remaining == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn missing_preview_and_invalid_archives_have_specific_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.3mf");
        let gcode = dir.path().join("output.gcode");
        let output = dir.path().join("output.3mf");
        archive(&output, &[("Metadata/plate_1.gcode", b";TIME:17")]);
        let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, true).unwrap();
        assert_eq!(prepared.estimate.seconds, Some(17));
        assert!(prepared.estimate.preview.is_none());
        assert!(!dir.path().join("preview.png").exists());
        archive(&input, &[("model", b"keep")]);
        finish(&input, &gcode, &output, OutputKind::ThreeMf, false).unwrap();
        let mut zip = open_zip(&output).unwrap();
        assert!(matches!(
            zip.by_name("Metadata/plate_1.png"),
            Err(zip::result::ZipError::FileNotFound)
        ));
        drop(zip);
        std::fs::write(&input, b"not a zip").unwrap();
        let expected = zip_error(
            zip::ZipArchive::new(File::open(&input).unwrap())
                .err()
                .unwrap(),
        );
        assert_eq!(open_zip(&input).err().unwrap(), expected);
        assert!(expected.starts_with("Cannot read or save slicer 3MF: "));
    }

    #[test]
    fn corrupt_preview_local_header_does_not_block_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.3mf");
        let gcode = dir.path().join("output.gcode");
        let output = dir.path().join("output.3mf");
        archive(
            &output,
            &[
                ("Metadata/plate_1.gcode", b";TIME:17"),
                ("Metadata/plate_1.png", PNG),
            ],
        );
        let mut bytes = std::fs::read(&output).unwrap();
        let local = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, b)| *b == b"PK\x03\x04")
            .nth(1)
            .unwrap()
            .0;
        bytes[local] = 0;
        std::fs::write(&output, bytes).unwrap();
        let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, true).unwrap();
        assert_eq!(prepared.estimate.seconds, Some(17));
        assert!(prepared.estimate.preview.is_none());
        assert!(!dir.path().join("preview.png").exists());
    }

    #[test]
    fn synthetic_preview_matrix_keeps_jobs_prepared() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
        let valid = format!("; thumbnail begin 32x32 12\n; {encoded}\n; thumbnail end\n");
        let multiple = format!("; thumbnail begin 16x16 1\n; !\n; thumbnail end\n{valid}");
        let huge =
            "; thumbnail begin 4294967295x4294967295 18446744073709551615\n; !\n; thumbnail end\n";
        for (name, text, image, expected) in [
            ("none", "", None, false),
            ("small", valid.as_str(), Some(PNG), true),
            ("several", multiple.as_str(), None, true),
            (
                "truncated",
                "; thumbnail begin 1x1\n; iVBORw==",
                Some(&PNG[..4]),
                false,
            ),
            (
                "wrong_type",
                "; thumbnail begin 1x1\n; YQ==\n; thumbnail end",
                Some(b"GIF89a".as_slice()),
                false,
            ),
            ("huge_declared", huge, None, false),
            ("odd_path", "", None, false),
        ] {
            for orca in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let input = dir.path().join("input.3mf");
                let gcode = dir.path().join("output.gcode");
                let output = dir.path().join("output.3mf");
                let text = format!(";TIME:17\n{text}\nG1 X0");
                if orca {
                    let mut entries = vec![("Metadata/plate_1.gcode", text.as_bytes())];
                    if let Some(image) = image {
                        entries.push(("Metadata/plate_1.png", image));
                    }
                    if name == "odd_path" {
                        entries.push(("Metadata/../plate_1.png", PNG));
                    }
                    archive(&output, &entries);
                } else {
                    std::fs::write(&gcode, &text).unwrap();
                }
                let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, orca).unwrap();
                assert_eq!(prepared.estimate.seconds, Some(17), "{name}");
                assert_eq!(
                    prepared.estimate.preview.is_some(),
                    expected,
                    "{name}: orca={orca}"
                );
                if let Some(path) = prepared.estimate.preview {
                    assert_eq!(std::fs::read(path).unwrap(), PNG);
                }
            }
        }
    }

    #[test]
    fn oversized_plate_preview_is_optional_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.3mf");
        let gcode = dir.path().join("output.gcode");
        let output = dir.path().join("output.3mf");
        // Highly compressible synthetic data must be rejected by declared size
        // before any preview output is created.
        let bytes = vec![0; MAX_PNG as usize + 1];
        archive(
            &output,
            &[
                ("Metadata/plate_1.gcode", b";TIME:17"),
                ("Metadata/plate_1.png", &bytes),
            ],
        );
        let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, true).unwrap();
        assert_eq!(prepared.estimate.seconds, Some(17));
        assert!(prepared.estimate.preview.is_none());
        assert!(!dir.path().join("preview.png").exists());
        archive(
            &output,
            &[
                ("Metadata/plate_1.gcode", b";TIME:17"),
                ("Metadata/plate_1.png", PNG),
            ],
        );
        let mut bytes = std::fs::read(&output).unwrap();
        let central = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, signature)| *signature == b"PK\x01\x02")
            .nth(1)
            .unwrap()
            .0;
        // Huge uncompressed size declaration, without allocating gigabytes.
        bytes[central + 24..central + 28].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
        std::fs::write(&output, bytes).unwrap();
        let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, true).unwrap();
        assert!(prepared.estimate.preview.is_none());
        assert!(!dir.path().join("preview.png").exists());
        let encoded = "A".repeat(MAX_PNG as usize * 4 / 3 + 5);
        assert!(thumbnail(&format!(
            "; thumbnail begin 1x1\n; {encoded}\n; thumbnail end"
        ))
        .is_none());
    }

    #[test]
    fn odd_time_estimates_survive_gcode_and_three_mf() {
        for key in [
            "TIME",
            "estimated printing time (normal mode)",
            "model printing time",
            "total estimated time",
        ] {
            let unit = if key == "TIME" { "" } else { "s" };
            for (value, seconds) in [
                (format!("0{unit}"), Some(0)),
                (format!("2678400{unit}"), Some(2_678_400)),
                (format!("-1{unit}"), None),
                ("NaN".into(), None),
                ("infinity".into(), None),
                ("01:02:03".into(), None),
                ("18446744073709551616s".into(), None),
            ] {
                for orca in [false, true] {
                    for kind in [OutputKind::Gcode, OutputKind::ThreeMf] {
                        let dir = tempfile::tempdir().unwrap();
                        let input = dir.path().join("input.3mf");
                        let gcode = dir.path().join("output.gcode");
                        let output = dir.path().join("output.3mf");
                        let text = format!("; {key}: {value}\nG1 X0\n");
                        archive(&input, &[("3D/demo.model", b"<model/>")]);
                        if orca {
                            archive(&output, &[("Metadata/plate_1.gcode", text.as_bytes())]);
                        } else {
                            std::fs::write(&gcode, &text).unwrap();
                        }
                        let prepared = finish(&input, &gcode, &output, kind, orca).unwrap();
                        assert_eq!(prepared.estimate.seconds, seconds, "{key}: {value}");
                        assert!(prepared.path.is_file());
                        let json = serde_json::to_value(&prepared.estimate).unwrap();
                        assert_eq!(
                            json.get("seconds").and_then(serde_json::Value::as_u64),
                            seconds
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn odd_material_estimates_are_exact_or_absent() {
        for (key, field, scale, suffix) in [
            ("Filament used", "filament_mm", 1000.0, "m"),
            ("filament used [mm]", "filament_mm", 1.0, ""),
            ("total filament length [mm]", "filament_mm", 1.0, ""),
            ("filament used [g]", "filament_g", 1.0, ""),
            ("total filament weight [g]", "filament_g", 1.0, ""),
        ] {
            for (value, expected) in [
                ("0", Some(0.0)),
                ("1.25, 2.5", Some(3.75 * scale)),
                ("1e3", Some(1000.0 * scale)),
                ("-1", None),
                ("NaN", None),
                ("inf", None),
                ("1e309", None),
                ("1, -2", None),
                ("1, NaN", None),
                ("1e308, 1e308", None),
                ("unknown", None),
                ("", None),
            ] {
                let estimate = parse(&format!("; {key} = {value}{suffix}\n"));
                let json = serde_json::to_value(estimate).unwrap();
                assert_eq!(
                    json.get(field).and_then(serde_json::Value::as_f64),
                    expected,
                    "{key}: {value}"
                );
            }
        }
    }

    #[test]
    fn cura_comments() {
        let estimate = parse(";FLAVOR:Marlin\n;TIME:123\n;Filament used: 1.2m\n");
        assert_eq!(estimate.seconds, Some(123));
        assert_eq!(estimate.filament_mm, Some(1200.0));
        for value in ["NaNm", "-1m", "1e309m", "1m3", "nonsense"] {
            assert!(parse(&format!(";Filament used: {value}"))
                .filament_mm
                .is_none());
        }
        assert!(parse(";TIME:18446744073709551616").seconds.is_none());
    }
    #[test]
    fn comments() {
        let prusa = parse(
            "; estimated printing time (normal mode) = 1d 2h 3m 4s\n; filament used [mm] = 120, 30\n; filament used [g] = 2.5\n; total layers count = 20",
        );
        assert_eq!(prusa.seconds, Some(93784));
        assert_eq!(prusa.filament_mm, Some(150.0));
        assert_eq!(prusa.filament_g, Some(2.5));
        assert_eq!(prusa.layers, Some(20));
        let orca = parse(
            "; model printing time: 1h 2m 3s; total estimated time: 1h 3m 4s\n; total filament length [mm] : 321.5\n; total filament weight [g] : 4.2\n; total layer number: 42",
        );
        assert_eq!(orca.seconds, Some(3784));
        assert_eq!(orca.filament_mm, Some(321.5));
        assert_eq!(orca.filament_g, Some(4.2));
        assert_eq!(orca.layers, Some(42));
        let absent = parse("G1 X0\n; filament used [g] = NaN\n; layer_count = -1\n");
        assert!(
            absent.seconds.is_none()
                && absent.filament_mm.is_none()
                && absent.filament_g.is_none()
                && absent.layers.is_none()
        );
    }
    #[test]
    fn reads_only_head_and_tail_and_bounds_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.gcode");
        let mut file = File::create(&path).unwrap();
        writeln!(file, "; estimated printing time (normal mode) = 4m").unwrap();
        file.write_all(&vec![b'\n'; REGION as usize]).unwrap();
        writeln!(file, "; filament used [g] = 999").unwrap();
        file.write_all(&vec![b'\n'; REGION as usize]).unwrap();
        writeln!(file, "; filament used [mm] = 100").unwrap();
        drop(file);
        let estimate = parse(&comment_regions(&path).unwrap());
        assert_eq!(estimate.seconds, Some(240));
        assert_eq!(estimate.filament_mm, Some(100.0));
        assert!(estimate.filament_g.is_none());
        assert!(copy_bounded(std::io::Cursor::new(b"12345"), &path, 4).is_err());
        std::fs::write(&path, b"GCDEbinary").unwrap();
        assert!(comment_regions(&path).unwrap_err().contains("binary"));
        File::create(&path).unwrap().set_len(MAX_GCODE + 1).unwrap();
        assert!(comment_regions(&path).unwrap_err().contains("512 MiB"));
    }
    #[test]
    fn printer_models_and_plates_are_read_from_plain_names() {
        for (text, expected) in [
            ("; printer_model = MK9\n", Some("MK9")),
            (";TARGET_MACHINE.NAME:Example S5\n", Some("Example S5")),
            ("; printer_model = \n; printer_model = \"A9\"\n", Some("A9")),
            ("; printer_model = A\u{1b}[2J\n", Some("A [2J")),
            (
                "; printer_model = Wei\u{df} \u{202e}MK9\u{200b}\n",
                Some("Wei\u{df} MK9"),
            ),
            ("printer_model = MK9\n; other = MK9\n", None),
        ] {
            assert_eq!(printer_model(text).as_deref(), expected, "{text:?}");
        }
        let long = printer_model(&format!("; printer_model = {}\n", "a".repeat(500)));
        assert_eq!(long.unwrap().len(), 128);
        for (name, expected) in [
            ("Metadata/plate_1.gcode", Some(1)),
            ("Metadata/plate_12.gcode", Some(12)),
            ("Metadata/plate_01.gcode", None),
            ("Metadata/plate_+1.gcode", None),
            ("Metadata/plate_1.gcode.md5", None),
            ("Metadata/plate_99999999999.gcode", None),
            ("plate_1.gcode", None),
        ] {
            assert_eq!(plate_number(name), expected, "{name}");
        }
    }
    #[test]
    fn thumbnails_and_invalid_estimates() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
        assert_eq!(
            thumbnail(&format!(
                "; thumbnail begin 1x1 12\n; {encoded}\n; thumbnail end"
            )),
            Some(PNG.to_vec())
        );
        for text in [
            "; thumbnail begin 1x1\n; !\n; thumbnail end",
            "; thumbnail begin 1x1\n; YQ==\n; thumbnail end",
            "; thumbnail end",
            "; thumbnail begin 1x1",
        ] {
            assert_eq!(thumbnail(text), None);
        }
        for value in [
            "",
            "12",
            "1x",
            "s",
            "18446744073709551615d",
            "18446744073709551615s 1s",
        ] {
            assert_eq!(time(value), None, "{value}");
        }
        assert_eq!(numbers("1e308,1e308"), None);
        assert_eq!(
            parse("; total estimated time = 2m\n; model printing time = 1m").seconds,
            Some(120)
        );
    }

    fn archive(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn archive_extraction_replacement_and_preview_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.3mf");
        let gcode = dir.path().join("output.gcode");
        let output = dir.path().join("output.3mf");
        archive(&output, &[("other", b"keep")]);
        assert_eq!(
            finish(&input, &gcode, &output, OutputKind::Gcode, true)
                .err()
                .unwrap(),
            "Slicer 3MF has no Metadata/plate_1.gcode."
        );
        archive(
            &output,
            &[
                ("Metadata/plate_1.gcode", b";TIME:42"),
                ("Metadata/plate_1.png", PNG),
            ],
        );
        let prepared = finish(&input, &gcode, &output, OutputKind::Gcode, true).unwrap();
        assert_eq!(prepared.estimate.seconds, Some(42));
        assert_eq!(
            std::fs::read(prepared.estimate.preview.unwrap()).unwrap(),
            PNG
        );
        let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
        let text = format!("; thumbnail begin 1x1\n; {encoded}\n; thumbnail end");
        archive(
            &output,
            &[
                ("Metadata/plate_1.gcode", text.as_bytes()),
                ("Metadata/plate_1.png", b"bad"),
            ],
        );
        assert!(finish(&input, &gcode, &output, OutputKind::Gcode, true)
            .unwrap()
            .estimate
            .preview
            .is_some());
        archive(
            &input,
            &[
                ("model", b"keep"),
                ("Metadata/plate_1.gcode", b"old"),
                ("Metadata/plate_1.png", b"old"),
            ],
        );
        finish(&input, &gcode, &output, OutputKind::ThreeMf, false).unwrap();
        let mut zip = open_zip(&output).unwrap();
        assert_eq!(zip.len(), 3);
        let mut actual = String::new();
        zip.by_name("Metadata/plate_1.gcode")
            .unwrap()
            .read_to_string(&mut actual)
            .unwrap();
        assert_eq!(actual, text);
        assert!(png_file(&dir.path().join("missing")).is_err());
        File::create(&input)
            .unwrap()
            .set_len(MAX_GCODE + 1)
            .unwrap();
        assert_eq!(
            open_zip(&input).err().unwrap(),
            "Slicer 3MF exceeds 512 MiB."
        );
        let mut zip = zip::ZipWriter::new(File::create(&input).unwrap());
        for n in 0..5001 {
            zip.start_file(n.to_string(), zip::write::SimpleFileOptions::default())
                .unwrap();
        }
        zip.finish().unwrap();
        assert_eq!(
            open_zip(&input).err().unwrap(),
            "Slicer 3MF exceeds 5,000 entries."
        );
    }

    #[test]
    fn boundary_without_newlines_cannot_make_an_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.gcode");
        std::fs::write(&path, vec![b'x'; REGION as usize + 10]).unwrap();
        assert_eq!(comment_regions(&path).unwrap(), "");
        assert!(copy_bounded(std::io::Cursor::new(b""), dir.path(), 1)
            .unwrap_err()
            .starts_with("Cannot read or save slicer output:"));
    }
}

#[cfg(test)]
mod exact_limit_tests {
    use super::*;
    #[test]
    fn copied_output_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output");
        for limit in [0, 8, MAX_PNG] {
            assert!(copy_bounded(std::io::repeat(0).take(limit), &path, limit).is_ok());
            assert_eq!(
                copy_bounded(std::io::repeat(0).take(limit + 1), &path, limit).unwrap_err(),
                format!("Slicer output exceeds {limit} bytes.")
            );
        }
    }
    #[test]
    fn gcode_size_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.gcode");
        let file = File::create(&path).unwrap();
        file.set_len(MAX_GCODE).unwrap();
        assert!(comment_regions(&path).is_ok());
        file.set_len(MAX_GCODE + 1).unwrap();
        assert_eq!(
            comment_regions(&path).unwrap_err(),
            "Slicer G-code exceeds 512 MiB."
        );
    }
    #[test]
    fn archive_byte_limit_and_one_past() {
        use std::io::Seek as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.3mf");
        // Padding before an empty archive keeps the archive valid without allocating 512 MiB.
        let mut cursor = std::io::Cursor::new(Vec::new());
        zip::ZipWriter::new(&mut cursor).finish().unwrap();
        let empty = cursor.into_inner();
        for size in [MAX_GCODE, MAX_GCODE + 1] {
            let mut file = File::create(&path).unwrap();
            file.seek(SeekFrom::Start(size - empty.len() as u64))
                .unwrap();
            file.write_all(&empty).unwrap();
            if size == MAX_GCODE {
                assert!(open_zip(&path).is_ok());
            } else {
                assert_eq!(
                    open_zip(&path).err().unwrap(),
                    "Slicer 3MF exceeds 512 MiB."
                );
            }
        }
    }
    #[test]
    fn archive_entry_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.3mf");
        for count in [5000, 5001] {
            let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
            for i in 0..count {
                writer
                    .start_file(
                        format!("entry{i}"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
            }
            writer.finish().unwrap();
            let result = open_zip(&path);
            if count == 5000 {
                assert_eq!(result.unwrap().len(), count);
            } else {
                assert_eq!(result.err().unwrap(), "Slicer 3MF exceeds 5,000 entries.");
            }
        }
    }
}
