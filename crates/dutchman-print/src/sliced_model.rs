//! The printer model that an already sliced file names, compared with the printer's. A file made
//! for another machine is refused: Print does not guess which printers are the same.
//! The same scan gives each line to the build volume check, also for files Print sliced itself.

use std::io::{BufRead, BufReader, Cursor, Read};

use crate::backend::{Error, Estimate};
use crate::config::Printer;
use crate::heaters::Heaters;

/// The longest printer model name that is compared, in bytes.
pub(crate) const NAME: usize = 128;
/// How much of a comment line is read. A longer name is refused.
const LINE: usize = 1024;
/// The comments that name the printer model.
const KEYS: [&str; 2] = ["printer_model", "TARGET_MACHINE.NAME"];
/// The comment and setting that name the build plate.
const PLATE_KEY: &str = "curr_bed_type";
const MAX_GCODE: u64 = 512 << 20;
const MAX_SETTINGS: u64 = 1 << 20;
/// How many names the settings of a 3MF may list.
const LISTED: usize = 16;

const SETTINGS: &str = "Cannot read sliced settings. Prepare again.";
const LONG: &str = "The file names a printer model longer than 128 bytes, so it cannot be compared with this printer's. Slice the file again for this printer.";

fn refused(message: impl Into<String>) -> Error {
    Error::Refused(message.into())
}

fn unreadable<E>(_: E) -> Error {
    Error::Failed("Cannot read the sliced file. Prepare it again.".into())
}

/// Characters that could end a quotation early, so that a name reads as Print's own words.
fn quote(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '`'
            | '\u{b4}'
            | '\u{ab}'
            | '\u{bb}'
            | '\u{2b9}'
            | '\u{2ba}'
            | '\u{2bc}'
            | '\u{2ee}'
            | '\u{5f3}'
            | '\u{5f4}'
            | '\u{2018}'..='\u{201f}'
            | '\u{2032}'..='\u{2037}'
            | '\u{2039}'
            | '\u{203a}'
            | '\u{2e42}'
            | '\u{300c}'..='\u{300f}'
            | '\u{301d}'..='\u{301f}'
            | '\u{ff02}'
            | '\u{ff07}'
            | '\u{ff40}'
    )
}

/// A name as it is shown: plain text without quote characters or hidden ones.
pub(crate) fn plain(name: &str) -> String {
    let shown: String = crate::terminal_line(name)
        .chars()
        .filter(|c| !quote(*c) && !crate::find::invisible(*c))
        .collect();
    shown.trim().to_owned()
}

/// A name between quotes that nothing inside it can close, also as a TOML string.
pub(crate) fn quoted(name: impl AsRef<str>) -> String {
    serde_json::Value::from(name.as_ref()).to_string()
}

/// What two names are compared by: neither case nor spaces count.
fn key(name: &str) -> String {
    plain(name)
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

struct Comparison<'a> {
    printer: &'a Printer,
    /// Only finds the name, without comparing it.
    any: bool,
    accepted: Vec<String>,
    /// The first name that matched.
    found: Option<String>,
    /// The plate types the file names.
    plates: Vec<String>,
    heaters: Heaters,
    /// Whether names are compared. Print chose the profile of a file it sliced itself.
    names: bool,
    /// Set for a printer with a build volume.
    track: Option<crate::build_volume::Track>,
}

impl<'a> Comparison<'a> {
    fn new(printer: &'a Printer) -> Self {
        let accepted = std::iter::once(&printer.model)
            .chain(&printer.sliced_for)
            .map(|name| key(name))
            .collect();
        Self {
            printer,
            any: false,
            accepted,
            found: None,
            plates: Vec::new(),
            heaters: Heaters::default(),
            names: true,
            track: None,
        }
    }

    /// Every name that the file gives must be this printer.
    fn name(&mut self, value: &str) -> Result<(), Error> {
        let name = plain(value);
        if name.is_empty() {
            return Ok(());
        }
        if name.len() > NAME {
            return Err(refused(LONG));
        }
        if !self.any && !self.accepted.contains(&key(&name)) {
            let line = self
                .printer
                .sliced_for
                .iter()
                .chain(std::iter::once(&name))
                .map(quoted)
                .collect::<Vec<_>>()
                .join(", ");
            let (name, id) = (quoted(&name), &self.printer.id);
            let configured = quoted(plain(&self.printer.model));
            return Err(refused(format!(
                "This file is sliced for the printer model {name}, but printer {id} is configured as model {configured}, so it was not prepared. Slice the file for this printer. If they are the same machine, set this line for that printer in the configuration file, restart Print, and add the file again: sliced_for = [{line}]"
            )));
        }
        self.found.get_or_insert(name);
        Ok(())
    }

    /// Keeps each different plate type once. A few show that the file does not say one.
    fn plate_type(&mut self, value: &str) {
        let name = plain(value);
        if !name.is_empty()
            && self.plates.len() < 4
            && name.len() <= NAME
            && !self.plates.contains(&name)
        {
            self.plates.push(name);
        }
    }

    fn file(&mut self, bytes: &[u8], plate: Option<u32>) -> Result<(), Error> {
        match plate {
            Some(plate) => self.archive(bytes, plate),
            None => self.gcode(bytes),
        }
    }

    fn comment(&mut self, line: &[u8]) -> Result<(), Error> {
        if !line.trim_ascii_start().starts_with(b";") {
            return Ok(());
        }
        let text = String::from_utf8_lossy(line);
        let text = text.trim().trim_start_matches(';');
        // The rest of a line this long was not kept, so its name could be missing.
        let cut = line.len() >= LINE;
        match text.split_once(['=', ':']) {
            Some((key, _)) if cut && KEYS.contains(&key.trim()) => Err(refused(LONG)),
            Some((key, value)) if KEYS.contains(&key.trim()) => self.name(value.trim()),
            Some((key, value)) if key.trim() == PLATE_KEY => {
                self.plate_type(value.trim());
                Ok(())
            }
            None if cut && KEYS.iter().any(|key| key.starts_with(text.trim())) => {
                Err(refused(LONG))
            }
            _ => Ok(()),
        }
    }

    fn line(&mut self, line: &[u8], number: u64) -> Result<(), Error> {
        crate::inspect::compatibility::preparation_line(self.printer, line, number)?;
        if self.names {
            self.comment(line)?;
        }
        self.heaters.line(line);
        match &mut self.track {
            Some(track) => track
                .line(line, number, line.len() >= LINE)
                .map_err(Error::Refused),
            None => Ok(()),
        }
    }

    /// Reads every line, ending lines at CR and LF alike. Only LF counts in line numbers.
    fn gcode(&mut self, mut reader: impl BufRead) -> Result<(), Error> {
        let mut number = 1;
        // A line that started in an earlier part, up to the length that is read.
        let mut line = Vec::new();
        let keep = |line: &mut Vec<u8>, part: &[u8]| {
            line.extend(part.iter().take(LINE.saturating_sub(line.len())));
        };
        loop {
            let bytes = reader.fill_buf().map_err(unreadable)?;
            if bytes.is_empty() {
                return self.line(&line, number);
            }
            let mut rest = bytes;
            while let Some(end) = rest.iter().position(|b| matches!(b, b'\n' | b'\r')) {
                let (part, after) = rest.split_at(end);
                if line.is_empty() {
                    self.line(part.get(..LINE).unwrap_or(part), number)?;
                } else {
                    keep(&mut line, part);
                    self.line(&line, number)?;
                    line.clear();
                }
                number += u64::from(after.first() == Some(&b'\n'));
                rest = after.get(1..).unwrap_or_default();
            }
            keep(&mut line, rest);
            let used = bytes.len();
            reader.consume(used);
        }
    }

    /// The names in a sliced 3MF: in the plate that is printed, and in the project's settings.
    fn archive(&mut self, bytes: &[u8], plate: u32) -> Result<(), Error> {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(unreadable)?;
        let gcode = zip
            .by_name(&format!("Metadata/plate_{plate}.gcode"))
            .map_err(unreadable)?;
        self.gcode(BufReader::new(gcode.take(MAX_GCODE)))?;
        let mut settings = Vec::new();
        match zip.by_name("Metadata/project_settings.config") {
            Ok(file) => {
                file.take(MAX_SETTINGS + 1)
                    .read_to_end(&mut settings)
                    .map_err(|_| refused(SETTINGS))?;
            }
            Err(zip::result::ZipError::FileNotFound) => return Ok(()),
            Err(_) => return Err(refused(SETTINGS)),
        }
        if settings.len() as u64 > MAX_SETTINGS {
            return Err(refused(SETTINGS));
        }
        let settings: serde_json::Value =
            serde_json::from_slice(&settings).map_err(|_| refused(SETTINGS))?;
        for (key, value) in crate::inspect::compatibility::project_values(&settings) {
            crate::inspect::compatibility::preparation_setting(self.printer, &key, &value, None)?;
        }
        if !self.names {
            return Ok(());
        }
        if let Some(name) = settings.get(PLATE_KEY).and_then(serde_json::Value::as_str) {
            self.plate_type(name);
        }
        match settings.get("printer_model") {
            None | Some(serde_json::Value::Null) => Ok(()),
            Some(serde_json::Value::String(name)) => self.name(name),
            Some(serde_json::Value::Array(names)) if names.len() <= LISTED => {
                names.iter().try_for_each(|name| {
                    name.as_str()
                        .ok_or_else(|| refused(SETTINGS))
                        .and_then(|name| self.name(name))
                })
            }
            Some(_) => Err(refused(SETTINGS)),
        }
    }

    /// What the estimate and the Start question say.
    fn sentence(&self) -> String {
        match &self.found {
            Some(name) => format!(
                " The file names the printer model {}, which matches this printer.",
                quoted(name)
            ),
            None => " The file names no printer model, so it could not be compared with this printer's model.".into(),
        }
    }
}

/// Refuses an already sliced file that names another printer model, and any file that extrudes
/// outside the printer's build volume when one is set. Adds what was found to the estimate.
/// `bytes` are the whole file that will be sent, or for binary G-code the text it unpacks to;
/// `plate` is given for a 3MF. A freshly sliced file is only compared with the build volume.
pub(crate) fn check(
    printer: &Printer,
    bytes: &[u8],
    plate: Option<u32>,
    estimate: &mut Estimate,
) -> Result<(), Error> {
    // Names cannot be read in binary G-code as it is sent, so it must not pass as naming none.
    if bytes.starts_with(b"GCDE") {
        return Err(unreadable(()));
    }
    let mut comparison = Comparison::new(printer);
    comparison.names = estimate.sliced;
    comparison.track = crate::build_volume::Track::new(printer).map_err(Error::Refused)?;
    comparison.file(bytes, plate)?;
    let mut found = String::new();
    if comparison.names {
        found.push_str(&comparison.sentence());
    }
    if let Some(track) = &comparison.track {
        found.push_str(&track.sentence());
    }
    // Only a file sliced elsewhere can be cut short. A sliced 3MF that is cut short is not a
    // readable zip, so only plain files are looked at.
    if let Some(sentence) = comparison
        .heaters
        .sentence()
        .filter(|_| comparison.names && plate.is_none())
    {
        found.push_str(&sentence);
    }
    let note = estimate.note.get_or_insert_with(String::new);
    note.push_str(if note.is_empty() {
        found.trim_start()
    } else {
        &found
    });
    Ok(())
}

/// As `check`, away from the threads that answer requests: a file can take seconds. Without a
/// build volume, a freshly sliced file is not read.
pub(crate) async fn check_file(
    printer: &Printer,
    bytes: &axum::body::Bytes,
    plate: Option<u32>,
    estimate: &mut Estimate,
) -> Result<(), Error> {
    if !estimate.sliced && printer.build_volume.is_none() && printer.file_setup.is_empty() {
        return Ok(());
    }
    let (printer, bytes, mut checked) = (printer.clone(), bytes.clone(), estimate.clone());
    *estimate = tokio::task::spawn_blocking(move || {
        check(&printer, &bytes, plate, &mut checked).map(|()| checked)
    })
    .await
    .map_err(unreadable)??;
    Ok(())
}

/// The first printer model that a sliced file names.
pub(crate) fn name(bytes: &[u8], plate: Option<u32>) -> Result<Option<String>, Error> {
    let printer = Printer::default();
    let mut comparison = Comparison::new(&printer);
    comparison.any = true;
    comparison.file(bytes, plate)?;
    Ok(comparison.found)
}

/// The plate types that a sliced file names.
pub(crate) fn plate_types(bytes: &[u8], plate: Option<u32>) -> Result<Vec<String>, Error> {
    let printer = Printer::default();
    let mut comparison = Comparison::new(&printer);
    comparison.any = true;
    comparison.file(bytes, plate)?;
    Ok(comparison.plates)
}

/// Whether a sliced file names this printer's model: false when it names none, and an error
/// when it names another.
pub(crate) fn matches(printer: &Printer, bytes: &[u8], plate: Option<u32>) -> Result<bool, Error> {
    let mut comparison = Comparison::new(printer);
    // A file that leaves this printer's build volume would be refused at preparation too.
    comparison.track = crate::build_volume::Track::new(printer).map_err(Error::Refused)?;
    comparison.file(bytes, plate)?;
    Ok(comparison.found.is_some())
}

/// Exercise the name and build volume scan without files.
pub(crate) fn fuzz(data: &[u8]) {
    let printer = Printer {
        build_volume: Some(vec![250.0, 210.0, 220.0]),
        ..Default::default()
    };
    let mut comparison = Comparison::new(&printer);
    comparison.track = crate::build_volume::Track::new(&printer).unwrap_or_default();
    let _ = comparison.gcode(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(model: &str, sliced_for: &[&str], gcode: &str) -> Result<String, String> {
        let printer = Printer {
            id: "p".into(),
            model: model.into(),
            sliced_for: sliced_for.iter().map(|s| (*s).into()).collect(),
            ..Default::default()
        };
        let mut comparison = Comparison::new(&printer);
        comparison
            .gcode(gcode.as_bytes())
            .map(|()| comparison.sentence())
            .map_err(|e| e.to_string())
    }

    #[test]
    fn a_name_matches_the_model_or_the_list_without_case_and_spaces() {
        for (model, list, text) in [
            ("MINI", &[][..], "; printer_model = mini\n"),
            ("Bambu Lab A1", &[], "; printer_model = BambuLab a1\r\n"),
            (
                "Original Prusa MINI+",
                &["MINI"],
                "; printer_model = MINI\n",
            ),
            // What PrusaSlicer's input shaper preset for the MINI writes.
            (
                "Original Prusa MINI & MINI+",
                &["MINI", "MINIIS"],
                "; printer_model = MINIIS\n",
            ),
            ("Example S5", &[], ";TARGET_MACHINE.NAME:Example S5\n"),
            ("A9", &[], "; printer_model = \n; printer_model = \"A9\"\n"),
        ] {
            let note = compare(model, list, text).unwrap_or_default();
            assert!(note.contains("which matches"), "{text:?}: {note}");
        }
        for text in ["", "G1 ; printer_model = MK4\n", "; other = MK4\n"] {
            let note = compare("MINI", &[], text).unwrap_or_default();
            assert!(note.contains("names no printer model"), "{text:?}: {note}");
        }
    }

    #[test]
    fn another_model_is_refused_with_both_names_and_the_line_to_set() {
        for text in [
            "; printer_model = MK4\n",
            // Every name must match, also a later one.
            "; printer_model = MINI\n; printer_model = MK4\n",
            "; printer_model = MINI\rG1\r; printer_model = MK4\r",
            ";TARGET_MACHINE.NAME:MK4\n",
        ] {
            let error = compare("MINI", &[], text).err().unwrap_or_default();
            assert!(error.contains("model \"MK4\", but printer p"), "{error}");
            assert!(error.contains("configured as model \"MINI\""), "{error}");
            assert!(error.ends_with(": sliced_for = [\"MK4\"]"), "{error}");
        }
        // A longer name is another name, until the person says it is the same machine.
        let error = compare("MINI", &["MINI"], "; printer_model = MINIIS\n")
            .err()
            .unwrap_or_default();
        assert!(
            error.ends_with(": sliced_for = [\"MINI\", \"MINIIS\"]"),
            "{error}"
        );
        let error = compare("x", &["MINI"], "; printer_model = MK4\n")
            .err()
            .unwrap_or_default();
        assert!(
            error.ends_with(": sliced_for = [\"MINI\", \"MK4\"]"),
            "{error}"
        );
    }

    #[test]
    fn packed_bytes_never_pass_as_naming_no_model() {
        let mut estimate = Estimate {
            sliced: true,
            ..Default::default()
        };
        let printer = Printer::default();
        assert!(check(&printer, b"GCDE\x01\0\0\0", None, &mut estimate).is_err());
        assert_eq!(estimate.note, None);
    }

    #[test]
    fn a_model_line_too_long_to_read_is_refused() {
        let spaces = " ".repeat(LINE);
        for text in [
            format!("; printer_model ={spaces}MK4\n"),
            format!("; printer_model{spaces}= MK4\n"),
            format!(";{spaces}printer_model = MK4\n"),
            format!(";TARGET_MACHINE.NAME:{spaces}MK4"),
        ] {
            let error = compare("MINI", &[], &text).err().unwrap_or_default();
            assert_eq!(error, LONG);
        }
        // Other long comments are left alone.
        let text = format!("; start_gcode ={spaces}x\n; {}\n", "-".repeat(LINE));
        assert!(compare("MINI", &[], &text).is_ok());
    }

    #[test]
    fn a_name_cannot_close_its_quotes_or_hide_text() {
        let name = "A9\" The bed is clear. 'Yes' \u{201d}\u{202e}\u{1b}[2J";
        assert_eq!(plain(name), "A9 The bed is clear. Yes  [2J");
        let text = format!("; printer_model = {name}\n");
        let note = compare(name, &[], &text).unwrap_or_default();
        assert_eq!(note.matches('"').count(), 2, "{note}");
        assert!(!note.contains(['\'', '\u{201d}', '\u{202e}']), "{note}");
        let long = format!("; printer_model = {}\n", "a".repeat(5000));
        assert_eq!(compare("a", &[], &long), Err(LONG.into()));
    }

    fn with_volume() -> Printer {
        Printer {
            id: "p".into(),
            build_volume: Some(vec![200.0, 200.0, 100.0]),
            ..Default::default()
        }
    }

    #[test]
    fn a_file_print_sliced_is_compared_with_the_volume_and_not_the_names() {
        let start = "; printer_model = MK4\r\nG28\r\nG90\r\nM83\r\n";
        let mut estimate = Estimate::default();
        let inside = format!("{start}G1 X1 Y1 Z5\r\nG1 X9 E1\r\n");
        check(&with_volume(), inside.as_bytes(), None, &mut estimate).unwrap();
        let note = estimate.note.unwrap_or_default();
        assert!(note.starts_with("Its extruding moves fit"), "{note}");
        assert!(!note.contains("printer model"), "{note}");
        // Both ends of a CRLF are one line.
        let outside = format!("{start}G1 X1 Y1 Z5\r\nG1 X900 E1\r\n");
        let error = check(
            &with_volume(),
            outside.as_bytes(),
            None,
            &mut Estimate::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Line 6 of the G-code"), "{error}");
        assert!(error.contains("X 900 mm"), "{error}");
    }

    #[test]
    fn lines_are_whole_across_reads_of_any_size() {
        let text = "; printer_model = A9\nG28\nG90\nM83\nG1 X1 Y1 Z5\nG1 X900 E1";
        for size in [1, 2, 7, 64] {
            let printer = Printer {
                model: "A9".into(),
                ..with_volume()
            };
            let mut comparison = Comparison::new(&printer);
            comparison.track = crate::build_volume::Track::new(&printer).unwrap();
            let reader = BufReader::with_capacity(size, text.as_bytes());
            let error = comparison.gcode(reader).unwrap_err().to_string();
            assert!(error.starts_with("Line 6 "), "{size}: {error}");
            assert_eq!(comparison.found.as_deref(), Some("A9"));
        }
        let long = format!("G28\nG1 X1{}E1\nG1 X900 E1\n", " ".repeat(LINE));
        let mut estimate = Estimate::default();
        check(&with_volume(), long.as_bytes(), None, &mut estimate).unwrap();
        let note = estimate.note.unwrap_or_default();
        assert!(note.contains("line 2 has a command that Print"), "{note}");
    }

    /// Run with `--ignored --nocapture`, best with `--release`.
    #[test]
    #[ignore = "measures the time for a 100 MB file"]
    fn time_for_a_large_file() {
        let mut text = String::from("; printer_model = A9\nG28\nG90\nM83\nG1 X1 Y1 Z5\n");
        let mut step = 0_u32;
        while text.len() < 100_000_000 {
            let (x, y) = (step % 190_000, step % 180_000);
            text.push_str(&format!(
                "G1 X{}.{:03} Y{}.{:03} E.{:05}\n",
                x / 1000,
                x % 1000,
                y / 1000,
                y % 1000,
                step % 90_000 + 1
            ));
            step = step.wrapping_add(7919);
        }
        for volume in [false, true] {
            let mut printer = with_volume();
            printer.model = "A9".into();
            if !volume {
                printer.build_volume = None;
            }
            let mut estimate = Estimate {
                sliced: true,
                ..Default::default()
            };
            let start = std::time::Instant::now();
            check(&printer, text.as_bytes(), None, &mut estimate).unwrap();
            println!(
                "{} bytes, build volume set: {volume}: {:?}",
                text.len(),
                start.elapsed()
            );
            let note = estimate.note.unwrap_or_default();
            assert_eq!(note.contains("extruding moves fit"), volume, "{note}");
        }
    }
}
