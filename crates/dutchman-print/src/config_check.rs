//! `config-check`: reports what a config will do, using the loader every command uses. It
//! only reads local files: it never opens a connection or starts a program.

use std::path::Path;

use serde::Serialize;

use crate::config::{Config, Printer};

/// Why this config file was chosen.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChosenBy {
    Flag,
    Environment,
    Default,
}

#[derive(Serialize)]
pub struct File {
    pub path: String,
    pub chosen_by: ChosenBy,
    /// Whether group or others have any access. Unknown off Unix or when the file is missing.
    pub others_can_access: Option<bool>,
}

#[derive(Serialize)]
pub struct PrinterCheck {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub can: Vec<&'static str>,
    pub slicer: Option<String>,
}

#[derive(Serialize)]
pub struct SlicerCheck {
    pub name: String,
    pub kind: String,
    /// Whether a printer slices with it. Problems are reported only for needed slicers.
    pub needed: bool,
    pub executable: Option<String>,
    /// The configured path, or the folders searched for the executable.
    pub searched: Vec<String>,
}

#[derive(Serialize)]
pub struct Report {
    pub config: File,
    pub backend: Option<String>,
    pub printers: Vec<PrinterCheck>,
    pub slicers: Vec<SlicerCheck>,
    pub problems: Vec<String>,
    pub ok: bool,
}

pub fn check(path: &Path, chosen_by: ChosenBy) -> Report {
    let mut report = Report {
        config: File {
            path: shown(path),
            chosen_by,
            others_can_access: others_can_access(path),
        },
        backend: None,
        printers: Vec::new(),
        slicers: Vec::new(),
        problems: Vec::new(),
        ok: false,
    };
    match Config::load(path) {
        Ok(config) => inspect(&config, &mut report),
        Err(message) => report.problems.push(crate::terminal_line(&message)),
    }
    report.ok = report.problems.is_empty();
    report
}

fn inspect(config: &Config, report: &mut Report) {
    let real = config.backend.kind == "printers";
    report.backend = Some(config.backend.kind.clone());
    let private = private_values(config);
    let public = |text: &str| {
        if private
            .iter()
            .any(|value| text == *value || (value.len() >= 4 && text.contains(value)))
        {
            "[redacted]".to_owned()
        } else {
            crate::terminal_line(text)
        }
    };
    let slicers: Vec<(Option<&String>, &crate::slicer::Config)> = config
        .slicer
        .iter()
        .map(|slicer| (None, slicer))
        .chain(config.slicers.iter().map(|(name, s)| (Some(name), s)))
        .collect();
    let label = |name: Option<&String>| name.map_or("slicer".into(), |name| public(name));
    let mut needed = Vec::new();

    for printer in &config.printers {
        let id = public(&printer.id);
        let slices = !config.sliced_only(printer)
            && if real {
                !crate::config::sliceless(printer)
            } else {
                config.backend.slice
            };
        let mut slicer = None;
        if slices {
            match config.slicer_for(printer) {
                Ok(chosen) => {
                    needed.push(chosen);
                    slicer = slicers
                        .iter()
                        .find(|(_, s)| std::ptr::eq(*s, chosen))
                        .map(|(name, _)| label(*name));
                }
                Err(message) => report.problems.push(public(&message)),
            }
        }
        let mut can = vec!["monitor"];
        if !real || !crate::config::sliceless(printer) {
            can.push("prepare");
        }
        can.extend(if real {
            crate::printers::configured_controls(printer)
        } else {
            crate::backend::ALL_CONTROLS.to_vec()
        });
        report.printers.push(PrinterCheck {
            name: public(&printer.name),
            kind: if real {
                printer.kind.clone().unwrap_or_default()
            } else {
                "simulated".into()
            },
            can,
            slicer,
            id: id.clone(),
        });
        if real {
            if let Some(problem) = trust_problem(printer) {
                report.problems.push(format!("Printer {id}: {problem}"));
            }
        }
    }

    for (name, slicer) in &slicers {
        let needed = needed.iter().any(|n| std::ptr::eq(*n, *slicer));
        let key = name.map_or("slicer".into(), |name| format!("slicers.{}", public(name)));
        let (executable, searched) = crate::slicer::locate(slicer);
        if needed {
            if executable.is_none() {
                report.problems.push(format!(
                    "Cannot find {}. Install it, or set {key}.path to its executable.",
                    slicer.kind
                ));
            }
            if slicer
                .definition
                .iter()
                .chain(&slicer.settings)
                .any(|file| !readable_file(file))
            {
                report.problems.push(format!(
                    "Cannot read a Cura file. Make the files in {key}.definition and {key}.settings readable."
                ));
            }
            if slicer
                .datadir
                .as_ref()
                .is_some_and(|dir| std::fs::read_dir(dir).is_err())
            {
                report.problems.push(format!(
                    "Cannot read the slicer data folder. Set {key}.datadir to an existing, readable folder."
                ));
            }
        }
        report.slicers.push(SlicerCheck {
            name: label(*name),
            kind: slicer.kind.clone(),
            needed,
            executable: executable.as_deref().map(shown),
            searched: searched.iter().map(|path| shown(path)).collect(),
        });
    }
}

/// Only Bambu takes a `ca_file`. Loading its trust reads that file and connects nowhere.
fn trust_problem(printer: &Printer) -> Option<String> {
    let file = printer.ca_file.as_ref()?;
    // Opening a pipe or device could wait forever.
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file()) {
        return Some("Cannot find ca_file. Set ca_file to an existing PEM CA certificate.".into());
    }
    crate::bambu::tls(printer)
        .err()
        .map(|message| format!("{message} Set ca_file to a readable PEM CA certificate."))
}

/// Configured values that must not appear in the report, even when reused as a name.
fn private_values(config: &Config) -> Vec<String> {
    let mut values = Vec::new();
    for p in &config.printers {
        for url in [&p.url, &p.proxy].into_iter().flatten() {
            values.push(url.clone());
            if let Ok(uri) = url.parse::<axum::http::Uri>() {
                values.extend(crate::http_host(&uri).map(str::to_owned));
            }
        }
        values.extend(
            [
                &p.host,
                &p.serial,
                &p.access_code,
                &p.cert_sha256,
                &p.api_key,
                &p.password,
                &p.mainboard_id,
            ]
            .into_iter()
            .flatten()
            .cloned(),
        );
    }
    values.retain(|value| !value.is_empty());
    values
}

fn shown(path: &Path) -> String {
    crate::terminal_line(&path.display().to_string())
}

fn readable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file()) && std::fs::File::open(path).is_ok()
}

#[cfg(unix)]
fn others_can_access(path: &Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn others_can_access(_: &Path) -> Option<bool> {
    None
}

impl Report {
    pub fn summary(&self) -> String {
        let chosen = match self.config.chosen_by {
            ChosenBy::Flag => "from --config",
            ChosenBy::Environment => "from DUTCHMAN_PRINT_CONFIG",
            ChosenBy::Default => "the default path",
        };
        let mut text = format!("Config: {} ({chosen})\n", self.config.path);
        if let Some(others) = self.config.others_can_access {
            text.push_str(if others {
                "Access: group or others\n"
            } else {
                "Access: only you\n"
            });
        }
        if let Some(backend) = &self.backend {
            text.push_str(&format!("Backend: {backend}\n"));
        }
        for p in &self.printers {
            text.push_str(&format!(
                "Printer {}: {} ({}); can {}; slicer {}\n",
                p.id,
                p.name,
                p.kind,
                p.can.join(", "),
                p.slicer.as_deref().unwrap_or("none")
            ));
        }
        for s in &self.slicers {
            let found = s
                .executable
                .clone()
                .unwrap_or_else(|| format!("not found; looked in {}", s.searched.join(", ")));
            text.push_str(&format!(
                "Slicer {} ({}{}): {found}\n",
                s.name,
                s.kind,
                if s.needed { "" } else { ", not used" }
            ));
        }
        for problem in &self.problems {
            text.push_str(&format!("Problem: {problem}\n"));
        }
        if self.ok {
            text.push_str("Everything needed is there. Nothing was contacted or started.\n");
        }
        text
    }
}
