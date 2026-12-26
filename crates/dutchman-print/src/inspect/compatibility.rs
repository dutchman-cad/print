//! Offline facts, shared with preparation. Unknown facts never authorize printing.
use crate::config::Printer;
use crate::upload::ModelKind;
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Setup {
    pub nozzle_diameter: Option<f64>,
    pub filament_types: Option<Vec<String>>,
    pub firmware_flavor: Option<String>,
}
impl Setup {
    pub(crate) fn is_empty(&self) -> bool {
        self.nozzle_diameter.is_none()
            && self.filament_types.is_none()
            && self.firmware_flavor.is_none()
    }
    pub(crate) fn validate(&self, printer: &Printer) -> Result<(), String> {
        let plain =
            |s: &str| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control);
        if self
            .nozzle_diameter
            .is_some_and(|n| !n.is_finite() || n <= 0.0 || n > 10.0)
            || self
                .filament_types
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 64 || v.iter().any(|s| !plain(s)))
            || self.firmware_flavor.as_ref().is_some_and(|s| !plain(s))
            || self
                .nozzle_diameter
                .zip(printer.nozzle_diameter)
                .is_some_and(|(a, b)| (a - b).abs() > 0.0001)
        {
            return Err(format!("Printer {} has invalid file_setup settings. Set a positive nozzle diameter up to 10 mm, up to 64 plain filament types, and a plain firmware flavor; nozzle_diameter settings must agree.", printer.id));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Check {
    pub point: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub detail: String,
}
impl Check {
    fn new(point: &str, status: &str, line: Option<u64>, detail: impl Into<String>) -> Self {
        Self {
            point: point.into(),
            status: status.into(),
            line,
            detail: detail.into(),
        }
    }
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Comparison {
    pub printer: String,
    pub checks: Vec<Check>,
}
impl Comparison {
    fn update(&mut self, check: Check) {
        if let Some(old) = self.checks.iter_mut().find(|c| c.point == check.point) {
            // A later matching comment must not hide a mismatch or an unreadable setting.
            if old.status != "doesn't fit" && (old.line.is_none() || check.status != "fits") {
                *old = check;
            }
        }
    }
    pub(super) fn setting(&mut self, printer: &Printer, key: &str, value: &str, line: Option<u64>) {
        for check in setting_checks(printer, key, value, line) {
            self.update(check);
        }
    }
}

pub(super) struct Tracker<'a> {
    printer: &'a Printer,
    track: Option<crate::build_volume::Track>,
    answer: Comparison,
    volume_error: Option<(u64, String)>,
}
impl<'a> Tracker<'a> {
    pub(super) fn new(printer: &'a Printer, kind: Option<ModelKind>) -> Result<Self, String> {
        let mut checks = Vec::new();
        for (point, fix) in [
            ("build volume", "Set build_volume and, for a shifted bed, build_volume_origin in the configuration."),
            ("nozzle diameter", "Set nozzle_diameter or file_setup.nozzle_diameter in the configuration, and export a nozzle_diameter comment."),
            ("filament count", "Set file_setup.filament_types in the configuration, and export filament_type comments."),
            ("material", "Set file_setup.filament_types in the configuration, and export filament_type comments."),
            ("firmware flavor", "Set file_setup.firmware_flavor in the configuration, and export gcode_flavor or FLAVOR comments."),
        ] { checks.push(Check::new(point, "unknown", None, fix)); }
        let options = crate::backend::Options::default();
        let result = match (kind, printer.kind.as_deref()) {
            (_, None) => None,
            (_, Some("elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1")) => Some(Err("This printer does not take these sliced files through Print. Use its supported application.".into())),
            (Some(ModelKind::Gcode), _) => Some(crate::sliced::check_gcode(printer, &options).map_err(|e| e.to_string())),
            (Some(ModelKind::Bgcode), _) => Some(crate::sliced::check_bgcode(printer, &options).map_err(|e| e.to_string())),
            (Some(ModelKind::ThreeMf), Some("bambu")) => Some(Ok(())),
            (Some(ModelKind::ThreeMf), _) => Some(Err("This printer takes already sliced G-code instead of a sliced 3MF. Export G-code for it.".into())),
            _ => None,
        };
        checks.push(match result {
            Some(Ok(())) => Check::new(
                "file kind",
                "fits",
                None,
                "This configured printer kind takes this file kind.",
            ),
            Some(Err(message)) => Check::new("file kind", "doesn't fit", None, message),
            None => Check::new(
                "file kind",
                "unknown",
                None,
                "Set the printer kind in the configuration and choose a supported file extension.",
            ),
        });
        Ok(Self {
            printer,
            track: crate::build_volume::Track::new(printer)?,
            answer: Comparison {
                printer: printer.id.clone(),
                checks,
            },
            volume_error: None,
        })
    }
    pub(super) fn line(&mut self, bytes: &[u8], line: u64) -> Result<(), String> {
        if self.volume_error.is_none() {
            if let Some(track) = &mut self.track {
                if let Err(message) = track.line(bytes, line, false) {
                    self.volume_error = Some((line, message));
                }
            }
        }
        for (key, value) in comments(bytes) {
            self.answer.setting(self.printer, key, value, Some(line));
        }
        Ok(())
    }
    pub(super) fn finish(mut self) -> Comparison {
        if let Some((line, message)) = self.volume_error {
            self.answer.update(Check::new(
                "build volume",
                "doesn't fit",
                Some(line),
                message,
            ));
        } else if let Some(track) = self.track {
            let detail = track.sentence();
            let status = if detail.starts_with(" Its extruding moves fit") {
                "fits"
            } else {
                "unknown"
            };
            self.answer
                .update(Check::new("build volume", status, None, detail.trim()));
        }
        self.answer
    }
}

fn comments(bytes: &[u8]) -> Vec<(&str, &str)> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.trim().strip_prefix(';'))
        .map(super::metadata::comments)
        .unwrap_or_default()
}
fn names(value: &str) -> Option<Vec<String>> {
    let values: Vec<_> = value
        .split([';', ','])
        .take(65)
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    (values.len() <= 64 && values.iter().all(|v| !v.is_empty() && v.len() <= 128)).then_some(values)
}
/// The same verdicts are used by inspection and preparation; only known mismatches refuse preparation.
fn setting_checks(printer: &Printer, key: &str, value: &str, line: Option<u64>) -> Vec<Check> {
    let setup = &printer.file_setup;
    let pair = |point: &str, known: Option<bool>, fix: &str| {
        Check::new(point, match known { Some(true) => "fits", Some(false) => "doesn't fit", None => "unknown" }, line, match known { Some(true) => "The file agrees with the configured printer settings.", Some(false) => "The file differs from the configured printer settings. Slice it for this printer or correct the configuration.", None => fix })
    };
    match key {
        "nozzle_diameter" => {
            let installed = setup.nozzle_diameter.or(printer.nozzle_diameter);
            let valid = value.parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0);
            let known = installed.zip(valid).map(|(installed, _)| {
                let bytes = format!("; nozzle_diameter = {value}\n");
                crate::printers::check_nozzle(bytes.as_bytes(), &serde_json::json!({"info":{"nozzle_diameter":installed}})).is_ok()
            });
            vec![pair("nozzle diameter", known, "Set nozzle_diameter or file_setup.nozzle_diameter in the configuration, and export a single nozzle_diameter comment. Multiple nozzle diameters are not supported yet offline.")]
        }
        "filament_type" | "filament type" | "material" => {
            let file = names(value);
            let configured = setup.filament_types.as_ref().map(|v| v.iter().map(|s| s.trim().to_ascii_lowercase()).collect::<Vec<_>>());
            vec![pair("filament count", file.as_ref().zip(configured.as_ref()).map(|(a,b)| a.len() == b.len()), "Set file_setup.filament_types in the configuration, and export filament_type comments."),
                pair("material", file.zip(configured).map(|(a,b)| a == b), "Set file_setup.filament_types in the configuration, and export filament_type comments.")]
        }
        "gcode_flavor" | "FLAVOR" => vec![pair("firmware flavor", setup.firmware_flavor.as_ref().map(|f| f.eq_ignore_ascii_case(value.trim())), "Set file_setup.firmware_flavor in the configuration and export a gcode_flavor or FLAVOR comment.")],
        _ => Vec::new(),
    }
}
pub(crate) fn preparation_line(
    printer: &Printer,
    bytes: &[u8],
    line: u64,
) -> Result<(), crate::backend::Error> {
    if printer.file_setup.is_empty() && printer.nozzle_diameter.is_none() {
        return Ok(());
    }
    for (key, value) in comments(bytes) {
        preparation_setting(printer, key, value, Some(line))?;
    }
    Ok(())
}
pub(crate) fn preparation_setting(
    printer: &Printer,
    key: &str,
    value: &str,
    line: Option<u64>,
) -> Result<(), crate::backend::Error> {
    for check in setting_checks(printer, key, value, line) {
        if check.status == "doesn't fit" {
            return Err(crate::backend::Error::Refused(format!(
                "{}{} doesn't fit. {}",
                line.map(|n| format!("Line {n}: ")).unwrap_or_default(),
                check.point,
                check.detail
            )));
        }
    }
    Ok(())
}

/// Only scalar slicer metadata is read; unknown project fields are ignored.
pub(crate) fn project_values(
    value: &serde_json::Value,
) -> std::collections::BTreeMap<String, String> {
    let mut values = std::collections::BTreeMap::new();
    for key in [
        "slicer",
        "slicer_name",
        "slicer_version",
        "generator",
        "filament_type",
        "gcode_flavor",
        "nozzle_diameter",
        "layer_height",
        "first_layer_height",
        "initial_layer_print_height",
        "objects",
        "filament used [mm]",
        "filament used [g]",
        "total estimated time",
    ] {
        let Some(value) = value.get(key) else {
            continue;
        };
        let scalar = |v: &serde_json::Value| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        let text = if let Some(items) = value.as_array().filter(|v| v.len() <= 64) {
            items
                .iter()
                .map(scalar)
                .collect::<Option<Vec<_>>>()
                .map(|v| {
                    v.join(if matches!(key, "filament_type" | "objects") {
                        ";"
                    } else {
                        ","
                    })
                })
        } else {
            scalar(value)
        };
        if let Some(text) = text {
            values.insert(key.into(), text);
        }
    }
    values
}
