//! Whether each slicer's program, presets and Cura files are where preparation looks for them.
//! Uses preparation's own lookups. Starts no program and writes nothing.

use std::collections::HashSet;
use std::path::Path;

use serde::Serialize;

use super::cura::FileState;
use super::profiles::{self, Kind};
use super::{CatalogEntry, Config, LookupError};
use crate::config::Printer;

/// The loader refuses more; a refused config is checked too, so the limits are repeated here.
const MAX_SLICERS: usize = 64;
const MAX_SETTINGS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Found,
    Missing,
    CannotTell,
}

#[derive(Serialize)]
pub struct Item {
    pub slicer: String,
    /// The printer whose preset this is; null for a program or a Cura file.
    pub printer: Option<String>,
    /// The config key that names the thing looked for.
    pub key: String,
    /// The program, preset name or file; null when no path is configured and none was found.
    pub value: Option<String>,
    pub result: Outcome,
    /// Why, and what to do next; null when found.
    pub message: Option<String>,
}

impl Item {
    pub(crate) fn line(&self) -> String {
        let mut line = String::from(match self.result {
            Outcome::Found => "Found: ",
            Outcome::Missing => "Missing: ",
            Outcome::CannotTell => "Cannot tell: ",
        });
        if let Some(printer) = &self.printer {
            line.push_str(&format!("printer {printer}, "));
        }
        line.push_str(&self.key);
        if let Some(value) = &self.value {
            line.push_str(&format!(" \"{value}\""));
        }
        if let Some(message) = &self.message {
            line.push_str(&format!(". {message}"));
        }
        line.push('\n');
        line
    }
}

/// `jobs` are the printers that slice, each with its slicer. `public` hides private config
/// values; everything that comes from the config or the disk goes through it.
pub(crate) fn check(
    slicers: &[(Option<&String>, &Config)],
    jobs: &[(&Printer, &Config)],
    public: &dyn Fn(&str) -> String,
) -> Vec<Item> {
    let mut items = Vec::new();
    for (name, slicer) in slicers.iter().take(MAX_SLICERS) {
        if !matches!(slicer.kind.as_str(), "prusaslicer" | "orcaslicer" | "cura") {
            continue;
        }
        let one = Slicer {
            name: name.map_or("slicer", |name| name.as_str()),
            label: name.map_or("slicer".into(), |name| public(name)),
            key: name.map_or("slicer".into(), |name| format!("slicers.{}", public(name))),
            config: slicer,
            public,
        };
        let program = one.program();
        let installed = program.result == Outcome::Found;
        items.push(program);
        if slicer.kind == "cura" {
            one.cura_files(&mut items);
            continue;
        }
        let printers: Vec<&Printer> = jobs
            .iter()
            .filter(|(_, chosen)| std::ptr::eq(*chosen, *slicer))
            .map(|(printer, _)| *printer)
            .collect();
        one.presets(&printers, installed, &mut items);
    }
    items
}

struct Slicer<'a> {
    name: &'a str,
    label: String,
    key: String,
    config: &'a Config,
    public: &'a dyn Fn(&str) -> String,
}

/// The presets of one kind that preparation would choose from.
enum Names {
    Orca {
        catalog: Vec<CatalogEntry>,
        category: &'static str,
        searched: String,
        total_bytes: usize,
    },
    PrusaUser(HashSet<String>),
}

impl Slicer<'_> {
    fn item(&self, key: &str, value: Option<&Path>, result: Outcome, message: String) -> Item {
        Item {
            slicer: self.label.clone(),
            printer: None,
            key: format!("{}.{key}", self.key),
            value: value.map(|path| (self.public)(&path.display().to_string())),
            result,
            message: (result != Outcome::Found).then_some(message),
        }
    }

    fn program(&self) -> Item {
        let (executable, _) = super::locate(self.config);
        if let Some(path) = &executable {
            return self.item("path", Some(path), Outcome::Found, String::new());
        }
        let key = &self.key;
        let kind = &self.config.kind;
        let path = self.config.path.as_deref();
        let (result, message) = match path.map(std::fs::metadata) {
            None => (
                Outcome::Missing,
                format!("Cannot find {kind} in the usual folders. Install it, or set {key}.path to its executable."),
            ),
            Some(Ok(metadata)) if metadata.is_file() => (
                Outcome::Missing,
                format!("This file is not executable. Make it executable, or set {key}.path to the {kind} executable."),
            ),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => (
                Outcome::CannotTell,
                format!("You have no access to its folder. Allow access, or set {key}.path to another executable."),
            ),
            Some(_) => (
                Outcome::Missing,
                format!("There is no program here. Install {kind}, or set {key}.path to its executable."),
            ),
        };
        self.item("path", path, result, message)
    }

    fn cura_files(&self, items: &mut Vec<Item>) {
        if self.config.settings.len() > MAX_SETTINGS {
            return;
        }
        for (key, path, state) in super::cura::configured_files(self.config) {
            let setting = format!("{}.{key}", self.key);
            let (result, message) = match state {
                FileState::Found => (Outcome::Found, String::new()),
                FileState::Absent => (
                    Outcome::Missing,
                    format!("There is no file here. Put it back, or change {setting} to an existing file."),
                ),
                FileState::NotJson => (
                    Outcome::Missing,
                    format!("This file is not valid JSON, so there are no usable settings. Export it again, or change {setting} to a JSON file."),
                ),
                FileState::TooLarge => (
                    Outcome::Missing,
                    format!("This file takes the Cura files over 64 MiB, so a job would be refused. Change {setting} to a smaller file."),
                ),
                FileState::Unreadable => (
                    Outcome::CannotTell,
                    format!("You cannot read this file. Make it readable, or change {setting} to a readable file."),
                ),
            };
            items.push(self.item(key, Some(path), result, message));
        }
    }

    fn presets(&self, printers: &[&Printer], installed: bool, items: &mut Vec<Item>) {
        // Without a data folder setting, the folder depends on which program is installed.
        let root = if installed || self.config.datadir.is_some() {
            profiles::data_folder(self.name, self.config)
        } else {
            Err(format!(
                "The preset folder depends on the program, which was not found. Fix {}.path first.",
                self.key
            ))
        };
        // Read each kind once, however many printers use it.
        let kinds: Vec<_> = Kind::ALL
            .into_iter()
            .filter(|kind| printers.iter().any(|p| kind.configured(p).is_some()))
            .map(|kind| {
                let names = root
                    .as_ref()
                    .map_err(String::clone)
                    .and_then(|root| self.names(root, kind));
                (kind, names)
            })
            .collect();
        for printer in printers {
            for (kind, names) in &kinds {
                let Some(wanted) = kind.configured(printer) else {
                    continue;
                };
                let id = (self.public)(&printer.id);
                let key = format!("{}_profile", kind.name());
                let (result, message) = match names {
                    Ok(names) => self.preset(names, wanted, &format!("{key} of printer {id}")),
                    Err(reason) => (Outcome::CannotTell, (self.public)(reason)),
                };
                items.push(Item {
                    slicer: self.label.clone(),
                    printer: Some(id),
                    key,
                    value: Some((self.public)(wanted)),
                    result,
                    message: (result != Outcome::Found).then_some(message),
                });
            }
        }
    }

    fn names(&self, root: &Path, kind: Kind) -> Result<Names, String> {
        if self.config.kind != "orcaslicer" {
            let names = profiles::prusa_names(root, kind)?;
            return Ok(Names::PrusaUser(
                names.into_iter().map(|(name, _)| name).collect(),
            ));
        }
        let category = kind.orca_category();
        let searched = super::searched(root, category);
        let mut total_bytes = 0;
        let catalog = super::catalog(root, category, &mut total_bytes, &searched)?;
        Ok(Names::Orca {
            catalog,
            category,
            searched,
            total_bytes,
        })
    }

    fn preset(&self, names: &Names, wanted: &str, setting: &str) -> (Outcome, String) {
        let (catalog, category, searched, total_bytes) = match names {
            Names::PrusaUser(names) if names.contains(wanted) => {
                return (Outcome::Found, String::new());
            }
            Names::PrusaUser(_) => {
                return (
                    Outcome::CannotTell,
                    format!("This is not a user preset, but it may be a PrusaSlicer system preset, which Print cannot list. Look for it in PrusaSlicer; if it is not there, change {setting}."),
                );
            }
            Names::Orca {
                catalog,
                category,
                searched,
                total_bytes,
            } => (catalog, category, searched, *total_bytes),
        };
        let datadir = format!("{}.datadir", self.key);
        let refused = match super::resolve(catalog, category, wanted, searched, total_bytes) {
            // A merged preset is written to the job's folder instead.
            Ok(found) if found.merged.is_some() => return (Outcome::Found, String::new()),
            Ok(found) => match super::refuse_semicolon(&found.path) {
                Ok(()) => return (Outcome::Found, String::new()),
                Err(message) => message,
            },
            Err(LookupError::Missing { name, .. }) if name == wanted => {
                return (
                    Outcome::Missing,
                    format!("No OrcaSlicer preset has this name. Run `dutchman-print profiles` to list the names and change {setting}, or set {datadir} to the slicer's data folder."),
                );
            }
            Err(LookupError::Missing { name, .. }) => {
                return (
                    Outcome::Missing,
                    format!("It inherits from a preset that is not there: \"{}\". Install that preset in OrcaSlicer, or change {setting}.", (self.public)(&name)),
                );
            }
            Err(LookupError::Refused(message)) => message,
        };
        (
            Outcome::CannotTell,
            format!(
                "The preset is there, but a job would be refused: {}",
                (self.public)(&refused)
            ),
        )
    }
}
