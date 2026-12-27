//! `config-check`: reports what a config will do, using the loader every command uses. It
//! only reads local files: it never opens a connection or starts a program.

use std::path::Path;

use serde::Serialize;

use crate::config::{Config, Printer};
use crate::slicer::presence::{self, Outcome};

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
    /// What extruding moves are compared with. Left out when it is not set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_volume: Option<String>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<crate::messages::Summary>,
    pub config: File,
    pub backend: Option<String>,
    pub printers: Vec<PrinterCheck>,
    pub slicers: Vec<SlicerCheck>,
    /// Programs, presets and Cura files looked for with `--slicer`; absent without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slicer_checks: Option<Vec<presence::Item>>,
    pub problems: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folder_notes: Vec<String>,
    pub ok: bool,
}

/// `slicer` also looks for each slicer's program, presets and Cura files.
pub fn check(path: &Path, chosen_by: ChosenBy, slicer: bool) -> Report {
    let mut report = Report {
        messages: Vec::new(),
        config: File {
            path: shown(path),
            chosen_by,
            others_can_access: others_can_access(path),
        },
        backend: None,
        printers: Vec::new(),
        slicers: Vec::new(),
        slicer_checks: slicer.then(Vec::new),
        problems: Vec::new(),
        folder_notes: Vec::new(),
        ok: false,
    };
    match Config::load(path) {
        Ok(config) => inspect(&config, &mut report),
        Err(message) => {
            report.problems.push(crate::terminal_line(&message));
            // The loader does not say which Cura file is missing.
            if let Some(items) = &mut report.slicer_checks {
                if let Some(config) = Config::load_unvalidated(path) {
                    let private = config.private_values();
                    // Which printers would slice is not known, so nothing counts as unused.
                    let slicers = configured_slicers(&config);
                    *items = presence::check(&slicers, None, &[], &|text| redacted(&private, text));
                }
            }
        }
    }
    report.ok = report.problems.is_empty()
        && report.count(Outcome::Missing) == 0
        && report.count(Outcome::Refused) == 0;
    report
}

fn configured_slicers(config: &Config) -> Vec<(Option<&String>, &crate::slicer::Config)> {
    config
        .slicer
        .iter()
        .map(|slicer| (None, slicer))
        .chain(config.slicers.iter().map(|(name, s)| (Some(name), s)))
        .collect()
}

fn redacted(private: &[String], text: &str) -> String {
    if private
        .iter()
        .any(|value| text == *value || (value.len() >= 4 && text.contains(value)))
    {
        "[redacted]".to_owned()
    } else {
        crate::terminal_line(text)
    }
}

fn inspect(config: &Config, report: &mut Report) {
    report.messages = config
        .messages
        .iter()
        .map(crate::messages::Config::summary)
        .collect();
    let (problems, notes) = crate::inbox::inspect(config);
    report.problems.extend(problems);
    report.folder_notes = notes;
    let real = config.backend.kind == "printers";
    report.backend = Some(config.backend.kind.clone());
    let private = config.private_values();
    let public = |text: &str| redacted(&private, text);
    let slicers = configured_slicers(config);
    let label = |name: Option<&String>| name.map_or("slicer".into(), |name| public(name));
    let mut jobs = Vec::new();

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
                    jobs.push((printer, chosen));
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
            build_volume: crate::build_volume::Volume::of(printer)
                .ok()
                .flatten()
                .map(|volume| volume.describe()),
            id: id.clone(),
        });
        if real {
            if let Some(problem) = trust_problem(printer) {
                report.problems.push(format!("Printer {id}: {problem}"));
            }
        }
    }

    for (name, slicer) in &slicers {
        let needed = jobs.iter().any(|(_, n)| std::ptr::eq(*n, *slicer));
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
    if let Some(items) = &mut report.slicer_checks {
        let sliced_only: Vec<&Printer> = config
            .printers
            .iter()
            .filter(|printer| config.sliced_only(printer))
            .collect();
        *items = presence::check(&slicers, Some(&jobs), &sliced_only, &public);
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
    fn count(&self, outcome: Outcome) -> usize {
        self.slicer_checks
            .iter()
            .flatten()
            .filter(|item| item.result == outcome)
            .count()
    }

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
                "Printer {}: {} ({}); can {}; slicer {}{}\n",
                p.id,
                p.name,
                p.kind,
                p.can.join(", "),
                p.slicer.as_deref().unwrap_or("none"),
                p.build_volume
                    .as_ref()
                    .map(|volume| format!("; build volume {volume}"))
                    .unwrap_or_default()
            ));
        }
        for message in &self.messages {
            text.push_str(&format!(
                "Messages: {}; events {}; previews {}\n",
                message.kind,
                message.events.join(", "),
                if message.preview { "on" } else { "off" }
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
        for item in self.slicer_checks.iter().flatten() {
            text.push_str(&item.line());
        }
        for note in &self.folder_notes {
            text.push_str(&format!("Note: {note}\n"));
        }
        for problem in &self.problems {
            text.push_str(&format!("Problem: {problem}\n"));
        }
        let unknown = self.count(Outcome::CannotTell);
        if self.ok && unknown > 0 {
            text.push_str(&format!(
                "Nothing is known to be missing, but {unknown} of the slicer checks cannot tell. Nothing was contacted or started.\n"
            ));
        } else if self.ok {
            text.push_str("Everything needed is there. Nothing was contacted or started.\n");
        }
        text
    }
}
