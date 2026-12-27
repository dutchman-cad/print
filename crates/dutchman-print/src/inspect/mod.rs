//! Read-only, bounded file inspection. This module never constructs a backend.
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

pub mod api;
mod comparison;
pub mod compatibility;
mod metadata;

const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_LINE: u64 = 64 * 1024;
const MAX_ITEMS: usize = 4096;
const LIMIT: &str = "The inspection limit was reached. Export a smaller file and try again.";

#[derive(clap::Args)]
pub struct Flags {
    #[arg(required = true, num_args = 1..=2)]
    pub files: Vec<PathBuf>,
    #[arg(long, conflicts_with = "layers")]
    pub json: bool,
    /// Stream per-layer CSV instead of a summary.
    #[arg(long)]
    pub layers: bool,
    /// Compare with configured settings without contacting the printer.
    #[arg(long = "for", conflicts_with = "layers")]
    pub printer: Option<String>,
    /// Choose a sliced plate in a 3MF.
    #[arg(long, value_parser = crate::sliced::plate_field)]
    pub plate: Option<u32>,
}

#[derive(Default, Debug, Serialize, PartialEq)]
pub struct Layer {
    pub number: u64,
    pub height: f64,
    pub seconds: f64,
    pub extrusion_mm: f64,
    pub temperature: f64,
    pub fan: f64,
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Warning {
    /// The first line with this warning.
    pub line: u64,
    /// How many lines have it.
    pub count: u64,
    pub message: String,
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Event {
    pub line: u64,
    pub layer: u64,
    pub seconds: f64,
    pub command: String,
}
#[derive(Default, Debug, Serialize, PartialEq)]
pub struct Report {
    pub settings: BTreeMap<String, String>,
    pub plates: Vec<String>,
    pub preview_present: bool,
    pub lines: u64,
    pub layer_count: u64,
    pub extruded_min: Option<[f64; 3]>,
    pub extruded_max: Option<[f64; 3]>,
    pub highest_speed_mm_s: f64,
    pub acceleration: Option<f64>,
    pub travel_mm: f64,
    pub distance_mm: f64,
    pub extrusion_mm: f64,
    pub estimated_motion_seconds: f64,
    pub events: Vec<Event>,
    pub warnings: Vec<Warning>,
    pub start_commands: Vec<String>,
    pub end_commands: Vec<String>,
    pub limitations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<metadata::Summary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<compatibility::Comparison>,
}
impl Report {
    fn setting(&mut self, retained: &mut usize, key: &str, value: &str) -> Result<(), String> {
        let previous = self
            .settings
            .get(key)
            .map(|v| key.len() + v.len())
            .unwrap_or_default();
        *retained = retained
            .saturating_sub(previous)
            .checked_add(key.len() + value.len())
            .ok_or(LIMIT)?;
        if *retained > 1024 * 1024
            || (self.settings.len() >= MAX_ITEMS && !self.settings.contains_key(key))
        {
            return Err(LIMIT.into());
        }
        self.settings.insert(key.into(), value.into());
        Ok(())
    }
    fn warn(&mut self, line: u64, message: impl Into<String>) -> Result<(), String> {
        // A start macro that heats the nozzle would otherwise warn on every extrusion.
        let message = message.into();
        if let Some(known) = self.warnings.iter_mut().find(|w| w.message == message) {
            known.count = known.count.saturating_add(1);
            return Ok(());
        }
        if self.warnings.len() >= MAX_ITEMS {
            return Err(LIMIT.into());
        }
        self.warnings.push(Warning {
            line,
            count: 1,
            message,
        });
        Ok(())
    }
    pub fn text(&self) -> String {
        let mut out = format!("Lines: {}\nLayers: {}\nExtrusion: {:.2} mm\nTravel: {:.2} mm\nHighest speed: {:.2} mm/s\nPreview: {}\n", self.lines, self.layer_count, self.extrusion_mm, self.travel_mm, self.highest_speed_mm_s, self.preview_present);
        out.push_str(&format!(
            "Distance: {:.2} mm\nEstimated motion time: {:.2} s\n",
            self.distance_mm, self.estimated_motion_seconds
        ));
        if let Some(comparison) = &self.compatibility {
            out.push_str(&format!("For printer {}:\n", comparison.printer));
            for check in &comparison.checks {
                let line = check
                    .line
                    .map(|n| format!(" (line {n})"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "{}: {}{line}. {}\n",
                    check.point, check.status, check.detail
                ));
            }
        }
        if let Some(summary) = &self.summary {
            out.push_str("Slicer summary:\n");
            if let Some(slicer) = &summary.slicer {
                out.push_str(&format!(
                    "Slicer: {slicer} {}\n",
                    summary.slicer_version.as_deref().unwrap_or_default()
                ));
            }
            if let Some(height) = summary.layer_height_mm {
                out.push_str(&format!("Layer height: {height} mm\n"));
            }
            if let Some(height) = summary.first_layer_height_mm {
                out.push_str(&format!("First layer height: {height} mm\n"));
            }
            for material in &summary.materials {
                out.push_str(&format!("Material: {}", material.material));
                if let Some(length) = material.length_mm {
                    out.push_str(&format!(", {length} mm"));
                }
                if let Some(weight) = material.weight_g {
                    out.push_str(&format!(", {weight} g"));
                }
                out.push('\n');
            }
            for object in &summary.objects {
                out.push_str(&format!("Object: {object}\n"));
            }
            if let Some(seconds) = summary.slicer_seconds {
                out.push_str(&format!("Slicer's time: {seconds} s\n"));
            }
        }
        // Render all remaining fields too, so neither format hides report facts.
        if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(self) {
            for (key, value) in fields {
                if matches!(
                    key.as_str(),
                    "lines"
                        | "layer_count"
                        | "extrusion_mm"
                        | "travel_mm"
                        | "highest_speed_mm_s"
                        | "preview_present"
                        | "compatibility"
                        | "distance_mm"
                        | "estimated_motion_seconds"
                        | "summary"
                ) {
                    continue;
                }
                out.push_str(&format!("{key}: {value}\n"));
            }
        }
        for warning in &self.warnings {
            let more = if warning.count > 1 {
                format!(" ({} lines)", warning.count)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "Line {}{more}: {}\n",
                warning.line, warning.message
            ));
        }
        crate::terminal_text(&out)
    }
}
fn number(code: &str, letter: char) -> Option<f64> {
    let at = code.find(letter)?;
    let tail = code.get(at.checked_add(1)?..)?.trim_start();
    let end = tail
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '-' | '+'))
        .unwrap_or(tail.len());
    tail.get(..end)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && n.abs() <= 1e9)
}

/// Inspects one bounded stream. Layer rows are emitted immediately, never retained.
pub fn scan(
    input: impl BufRead,
    layer_row: impl FnMut(&Layer) -> Result<(), String>,
) -> Result<Report, String> {
    scan_for(input, layer_row, None, None)
}

fn scan_for(
    mut input: impl BufRead,
    mut layer_row: impl FnMut(&Layer) -> Result<(), String>,
    printer: Option<&crate::config::Printer>,
    kind: Option<crate::upload::ModelKind>,
) -> Result<Report, String> {
    let mut report = Report::default();
    let mut comparison = printer
        .map(|p| compatibility::Tracker::new(p, kind))
        .transpose()?;
    let mut plane = "G17";
    let mut relative_centers = true;
    let mut metadata_bytes = 0_usize;
    let mut event_bytes = 0_usize;
    let mut heaters = crate::heaters::Heaters::default();
    let mut position = [0.0_f64; 3];
    let mut extrusion = 0.0;
    let mut relative = false;
    let mut xyz_relative = false;
    let mut modes = 0;
    let mut homed = false;
    let mut feed = 0.0;
    let mut layer = Layer::default();
    let mut bytes = Vec::new();
    let mut total = 0_u64;
    let started = std::time::Instant::now();
    loop {
        bytes.clear();
        let count = input
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|_| "Cannot read the print file. Check the file and try again.")?;
        if count == 0 {
            break;
        }
        total = total.checked_add(count as u64).ok_or(LIMIT)?;
        if count as u64 > MAX_LINE || total > MAX_FILE {
            return Err(LIMIT.into());
        }
        report.lines += 1;
        if report.lines % 10_000 == 0 && started.elapsed() > std::time::Duration::from_secs(120) {
            return Err("Inspection took too long. Export a smaller file and try again.".into());
        }
        let line = report.lines;
        if !bytes.ends_with(b"\n") && !bytes.ends_with(b"\r") {
            report.warn(line, "The last line has no line ending and may be cut off. Check the export before printing.")?;
        }
        if let Some(comparison) = &mut comparison {
            comparison.line(&bytes, line)?;
        }
        let _ = crate::gcode_lines::lines(&bytes).map_err(|e| format!("{e}"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| "The G-code is not UTF-8 text. Export the file again.")?
            .trim();
        if let Some(comment) = text.strip_prefix(';') {
            let comment = comment.trim();
            if let Some(generator) = comment
                .strip_prefix("generated by ")
                .or_else(|| comment.strip_prefix("Generated with "))
            {
                report.setting(&mut metadata_bytes, "slicer", generator)?;
            }
            if let Some(name) = comment.strip_prefix("printing object ") {
                let name = name.split(" id:").next().unwrap_or(name).trim();
                report.setting(&mut metadata_bytes, &format!("object.{name}"), name)?;
            }
            for (key, value) in metadata::comments(comment) {
                report.setting(&mut metadata_bytes, key, value)?;
            }
            if comment.contains("thumbnail begin") {
                report.preview_present = true;
            }
            if comment == "LAYER_CHANGE" || comment.starts_with("LAYER:") {
                if report.layer_count > 0 {
                    layer_row(&layer)?;
                }
                report.layer_count += 1;
                layer = Layer {
                    number: report.layer_count,
                    height: position.get(2).copied().unwrap_or_default(),
                    temperature: layer.temperature,
                    fan: layer.fan,
                    ..Layer::default()
                };
            }
            continue;
        }
        if let Err(reason) = crate::upload::text_gcode(&bytes) {
            report.warn(
                line,
                reason.unwrap_or_else(|| {
                    "Print cannot send this text. Export the file again.".into()
                }),
            )?;
        }
        heaters.line(&bytes);
        let content = crate::gcode_lines::content(&bytes);
        let code = std::str::from_utf8(content)
            .map_err(|_| "Cannot read a command. Export the file again.")?
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase();
        let digits = code
            .chars()
            .skip(1)
            .take_while(char::is_ascii_digit)
            .count();
        let cmd_end = if code.as_bytes().get(digits + 1) == Some(&b'.') {
            digits
                + 2
                + code
                    .chars()
                    .skip(digits + 2)
                    .take_while(char::is_ascii_digit)
                    .count()
        } else {
            digits + 1
        };
        let cmd = code.get(..cmd_end).unwrap_or(&code);
        if code.is_empty() {
            continue;
        }
        if report.start_commands.len() < 16 {
            report.start_commands.push(code.clone());
        }
        if report.end_commands.len() == 16 {
            report.end_commands.remove(0);
        }
        report.end_commands.push(code.clone());
        match cmd {
            "G28" => {
                homed = true;
                position = [0.0; 3];
            }
            "G17" | "G18" | "G19" => {
                plane = if cmd == "G17" {
                    "G17"
                } else if cmd == "G18" {
                    "G18"
                } else {
                    "G19"
                };
                if plane != "G17" {
                    report.warn(line, format!("{plane} arcs are not supported yet. Export G17 arcs for movement estimates."))?;
                }
            }
            "G90.1" => relative_centers = false,
            "G91.1" => relative_centers = true,
            "G90" => xyz_relative = false,
            "G91" => xyz_relative = true,
            "M82" => {
                relative = false;
                modes |= 1;
            }
            "M83" => {
                relative = true;
                modes |= 2;
            }
            "G20" => {
                report.warn(line,"Inch units are not supported yet. Movement estimates stop here; export in millimeters.")?;
                return Err("Inch units are not supported yet. Export in millimeters.".into());
            }
            "G92" => {
                if let Some(e) = number(&code, 'E') {
                    extrusion = e;
                }
                for (axis, letter) in position.iter_mut().zip(['X', 'Y', 'Z']) {
                    if let Some(n) = number(&code, letter) {
                        *axis = n;
                    }
                }
            }
            "M104" | "M109" => {
                if let Some(n) = number(&code, 'S').or_else(|| number(&code, 'R')) {
                    layer.temperature = n;
                }
            }
            "M106" => layer.fan = number(&code, 'S').unwrap_or(255.0),
            "M107" => layer.fan = 0.0,
            "M204" => report.acceleration = number(&code, 'S').or_else(|| number(&code, 'P')),
            "G0" | "G1" | "G2" | "G3" => {
                if let Some(f) = number(&code, 'F') {
                    feed = f.max(0.0) / 60.0;
                    report.highest_speed_mm_s = report.highest_speed_mm_s.max(feed);
                }
                let old = position;
                for (axis, letter) in position.iter_mut().zip(['X', 'Y', 'Z']) {
                    if let Some(n) = number(&code, letter) {
                        *axis = if xyz_relative { *axis + n } else { n };
                    }
                }
                let mut distance = old
                    .iter()
                    .zip(position)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f64>()
                    .sqrt();
                let mut low = old;
                let mut high = position;
                if matches!(cmd, "G2" | "G3") {
                    let shape =
                        if plane == "G17" && relative_centers && number(&code, 'P').is_none() {
                            crate::build_volume::arc_motion(
                                old,
                                position,
                                cmd == "G2",
                                (number(&code, 'I'), number(&code, 'J')),
                                number(&code, 'R'),
                            )
                        } else {
                            None
                        };
                    if let Some((length, min, max)) = shape {
                        distance = length;
                        low = min;
                        high = max;
                    } else {
                        distance = 0.0;
                        let message = if plane != "G17" {
                            format!("{plane} arcs are not supported yet. This move is excluded from distance and time.")
                        } else if !relative_centers || number(&code, 'P').is_some() {
                            "Absolute arc centers and extra arc turns are not supported yet. This move is excluded from distance and time.".into()
                        } else {
                            "Impossible arc radius or center. This move is excluded from distance and time; export the file again.".into()
                        };
                        report.warn(line, message)?;
                    }
                }
                report.distance_mm += distance;
                let delta = number(&code, 'E')
                    .map(|e| {
                        let d = if relative { e } else { e - extrusion };
                        extrusion = if relative { extrusion + e } else { e };
                        d
                    })
                    .unwrap_or_default();
                if position.get(2).is_some_and(|z| *z < 0.0) {
                    report.warn(
                        line,
                        "Movement goes below the bed. Check the coordinate system before printing.",
                    )?;
                }
                if delta > 0.0 {
                    report.extrusion_mm += delta;
                    layer.extrusion_mm += delta;
                    if layer.temperature < 170.0 {
                        report.warn(line,"Extrusion has no hot nozzle target. Check start commands and printer macros before printing.")?;
                    }
                    let min = report.extruded_min.get_or_insert(old);
                    let max = report.extruded_max.get_or_insert(old);
                    for ((lo, hi), (a, b)) in min
                        .iter_mut()
                        .zip(max.iter_mut())
                        .zip(low.into_iter().zip(high))
                    {
                        *lo = lo.min(a).min(b);
                        *hi = hi.max(a).max(b);
                    }
                } else {
                    report.travel_mm += distance;
                }
                if feed > 0.0 {
                    let seconds = distance / feed;
                    let total = report.estimated_motion_seconds + seconds;
                    if total.is_finite() {
                        report.estimated_motion_seconds = total;
                        layer.seconds += seconds;
                    } else {
                        report.warn(line, "Motion time could not be estimated at this feed rate. Export a valid feed rate.")?;
                    }
                }
                layer.height = position.get(2).copied().unwrap_or_default();
            }
            _ => {}
        }
        if matches!(cmd, "M0" | "M1" | "M25" | "M600")
            || matches!(
                crate::gcode_lines::tool(crate::gcode_lines::command(&bytes)),
                crate::gcode_lines::Tool::Select(_)
            )
        {
            event_bytes = event_bytes.checked_add(code.len()).ok_or(LIMIT)?;
            if report.events.len() >= MAX_ITEMS || event_bytes > 1024 * 1024 {
                return Err(LIMIT.into());
            }
            report.events.push(Event {
                line,
                layer: report.layer_count,
                seconds: report.estimated_motion_seconds,
                command: code,
            });
        }
    }
    if report.layer_count > 0 {
        layer_row(&layer)?;
    }
    if !homed {
        report.warn(
            report.lines,
            "No homing command found. Check start commands and printer macros before printing.",
        )?;
    }
    if modes == 3 {
        report.warn(
            report.lines,
            "Absolute and relative extrusion modes are mixed. Check mode changes before printing.",
        )?;
    }
    if let Some(message) = heaters.sentence() {
        report.warn(report.lines, message.trim())?;
    }
    report.limitations.push("Motion time excludes acceleration, heating, pauses and printer macros. Temperature is a target, not a measurement. This report is not permission to print.".into());
    if report.lines == 0 {
        return Err("The print file is empty. Export it again.".into());
    }
    report.summary = metadata::summary(&report.settings);
    report.compatibility = comparison.map(compatibility::Tracker::finish);
    Ok(report)
}

pub fn file(path: &Path, row: impl FnMut(&Layer) -> Result<(), String>) -> Result<Report, String> {
    file_for(path, row, None, None)
}

fn file_for(
    path: &Path,
    mut row: impl FnMut(&Layer) -> Result<(), String>,
    plate: Option<u32>,
    printer: Option<&crate::config::Printer>,
) -> Result<Report, String> {
    let input = std::fs::File::open(path)
        .map_err(|_| "Cannot open the print file. Check its path and permissions.")?;
    if input
        .metadata()
        .map_err(|_| "Cannot read the file size.")?
        .len()
        > MAX_FILE
    {
        return Err(LIMIT.into());
    }
    let kind = crate::upload::ModelKind::from_name(path);
    if plate.is_some() && kind != Some(crate::upload::ModelKind::ThreeMf) {
        return Err("A plate can only be chosen for a sliced 3MF. Leave out --plate.".into());
    }
    match kind {
        Some(crate::upload::ModelKind::Gcode) => {
            scan_for(BufReader::new(input), row, printer, kind)
        }
        Some(crate::upload::ModelKind::Bgcode) => {
            let mut bytes = Vec::new();
            input
                .take(MAX_FILE + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Cannot read binary G-code.")?;
            if bytes.len() as u64 > MAX_FILE {
                return Err(LIMIT.into());
            }
            let decoded = crate::upload::bgcode::decode(&bytes).map_err(str::to_owned)?;
            let mut report = scan_for(std::io::Cursor::new(decoded.text), row, printer, kind)?;
            report.preview_present |= decoded.preview.is_some();
            Ok(report)
        }
        Some(crate::upload::ModelKind::ThreeMf) => {
            let mut archive = zip::ZipArchive::new(input)
                .map_err(|_| "Cannot read the 3MF archive. Export it again.")?;
            if archive.len() > MAX_ITEMS {
                return Err(LIMIT.into());
            }
            let mut plates = std::collections::BTreeSet::new();
            for i in 0..archive.len() {
                let entry = archive
                    .by_index(i)
                    .map_err(|_| "Cannot read a 3MF entry.")?;
                let name = entry.name().map_err(|_| "Cannot read a 3MF entry.")?;
                if let Some(number) = crate::slicer::output::plate_number(&name) {
                    if !plates.insert(number) {
                        return Err("The sliced 3MF repeats a plate. Export it again.".into());
                    }
                }
            }
            if plates.is_empty() {
                return Err("No sliced plate found.".into());
            }
            let (selected, _) = crate::sliced::choose(&plates, plate)?;
            let name = format!("Metadata/plate_{selected}.gcode");
            let entry = archive
                .by_name(&name)
                .map_err(|_| "Cannot read the sliced plate.")?;
            let mut report = scan_for(
                BufReader::new(entry.take(MAX_FILE + 1)),
                &mut row,
                printer,
                kind,
            )?;
            report.plates = plates
                .iter()
                .map(|p| format!("Metadata/plate_{p}.gcode"))
                .collect();
            report
                .settings
                .insert("selected_plate".into(), selected.to_string());
            let mut settings = Vec::new();
            match archive.by_name("Metadata/project_settings.config") {
                Ok(entry) => {
                    entry
                        .take(1024 * 1024 + 1)
                        .read_to_end(&mut settings)
                        .map_err(|_| "Cannot read sliced settings. Prepare again.")?;
                }
                Err(zip::result::ZipError::FileNotFound) => {}
                Err(_) => return Err("Cannot read sliced settings. Prepare again.".into()),
            }
            if !settings.is_empty() {
                if settings.len() > 1024 * 1024 {
                    return Err(LIMIT.into());
                }
                let value = serde_json::from_slice(&settings)
                    .map_err(|_| "Cannot read sliced settings. Prepare again.")?;
                let mut retained = report.settings.iter().map(|(k, v)| k.len() + v.len()).sum();
                for (key, value) in compatibility::project_values(&value) {
                    if let (Some(printer), Some(comparison)) = (printer, &mut report.compatibility)
                    {
                        comparison.setting(printer, &key, &value, None);
                    }
                    if !report.settings.contains_key(&key) {
                        report.setting(&mut retained, &key, &value)?;
                    }
                }
                report.summary = metadata::summary(&report.settings);
            }
            Ok(report)
        }
        _ => Err("Use a .gcode, .bgcode or sliced .3mf file.".into()),
    }
}

pub fn run(flags: &Flags, config_path: Option<PathBuf>) -> Result<(), String> {
    let config = if flags.printer.is_some() {
        Some(crate::config::Config::load(
            &config_path
                .map(Ok)
                .unwrap_or_else(crate::config::default_path)?,
        )?)
    } else {
        None
    };
    let printer =
        match (&config, &flags.printer) {
            (Some(config), Some(id)) => {
                Some(config.printers.iter().find(|p| &p.id == id).ok_or(
                    "Printer is not configured. Choose an id from the configuration file.",
                )?)
            }
            _ => None,
        };
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if flags.layers {
        writeln!(
            out,
            "layer,height_mm,motion_seconds,extrusion_mm,target_c,fan_255"
        )
        .map_err(|e| e.to_string())?;
    }
    let mut reports = Vec::new();
    for path in &flags.files {
        reports.push(file_for(
            path,
            |l| {
                if flags.layers {
                    writeln!(
                        out,
                        "{},{},{},{},{},{}",
                        l.number, l.height, l.seconds, l.extrusion_mm, l.temperature, l.fan
                    )
                    .map_err(|e| e.to_string())?;
                }
                Ok(())
            },
            flags.plate,
            printer,
        )?);
    }
    if flags.layers {
        return Ok(());
    }
    let text = if reports.len() == 2 {
        let a = reports.first().ok_or("Missing first file.")?;
        let b = reports.get(1).ok_or("Missing second file.")?;
        let differences = comparison::compare(a, b)?;
        if flags.json {
            serde_json::to_string_pretty(&differences).map_err(|e| e.to_string())?
        } else {
            comparison::text(&differences)
        }
    } else if flags.json {
        serde_json::to_string_pretty(reports.first().ok_or("Missing file.")?)
            .map_err(|e| e.to_string())?
    } else {
        reports.first().ok_or("Missing file.")?.text()
    };
    writeln!(out, "{}", crate::terminal_text(&text)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
