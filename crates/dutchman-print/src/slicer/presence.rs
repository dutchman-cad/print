//! Whether each slicer's program, presets and Cura files are where preparation looks for them.
//! Uses preparation's own lookups. Starts no program and writes nothing.

mod cura_parents;

use std::path::Path;

use serde::Serialize;

use super::cura::FileState;
use super::profiles::{self, Kind, Listed};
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
    /// It is there, and preparing a job would refuse it.
    Refused,
    CannotTell,
    /// Missing or refused, for a slicer that no printer uses.
    Note,
    /// A printer that takes only already sliced files.
    NotNeeded,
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
            Outcome::Refused => "Refused: ",
            Outcome::CannotTell => "Cannot tell: ",
            Outcome::Note => "Note: ",
            Outcome::NotNeeded => "Nothing to check: ",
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

/// `jobs` are the printers that slice, each with its slicer; `None` when the config was
/// refused, so that is not known. `public` hides private config values; everything that comes
/// from the config or the disk goes through it.
pub(crate) fn check(
    slicers: &[(Option<&String>, &Config)],
    jobs: Option<&[(&Printer, &Config)]>,
    sliced_only: &[&Printer],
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
        let printers: Vec<&Printer> = jobs
            .into_iter()
            .flatten()
            .filter(|(_, chosen)| std::ptr::eq(*chosen, *slicer))
            .map(|(printer, _)| *printer)
            .collect();
        let first = items.len();
        let program = one.program();
        let installed = program.result == Outcome::Found;
        items.push(program);
        if slicer.kind == "cura" {
            one.cura_files(&mut items);
        } else {
            one.presets(&printers, installed, &mut items);
        }
        // No job needs a slicer that no printer uses, so nothing wrong there is a problem.
        if jobs.is_some() && printers.is_empty() {
            for item in items.iter_mut().skip(first) {
                if matches!(item.result, Outcome::Missing | Outcome::Refused) {
                    item.result = Outcome::Note;
                    item.message = item
                        .message
                        .take()
                        .map(|message| format!("No printer uses this slicer. {message}"));
                }
            }
        }
    }
    items.extend(sliced_only.iter().map(|printer| Item {
        slicer: "none".into(),
        printer: Some(public(&printer.id)),
        key: "slicer".into(),
        value: Some("none".into()),
        result: Outcome::NotNeeded,
        message: Some("This printer takes only already sliced files.".into()),
    }));
    items
}

struct Slicer<'a> {
    name: &'a str,
    label: String,
    key: String,
    config: &'a Config,
    public: &'a dyn Fn(&str) -> String,
}

/// One kind's presets, or the result and reason when they cannot be searched.
type Catalog = Result<Orca, (Outcome, String)>;

/// Where one slicer's preset names are looked up.
enum Source {
    /// Why nothing can be looked up.
    Unknown(String),
    /// Read once for each kind, however many printers use it.
    Orca(Vec<(Kind, Catalog)>),
    /// The listing `profiles` shows.
    Prusa(Box<profiles::SlicerReport>),
}

/// The presets of one kind that preparation would choose from.
struct Orca {
    catalog: Vec<CatalogEntry>,
    category: &'static str,
    searched: String,
    total_bytes: usize,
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
        let mut usable = Config {
            definition: None,
            settings: Vec::new(),
            ..self.config.clone()
        };
        for (key, path, state) in super::cura::configured_files(self.config) {
            if matches!(state, FileState::Found | FileState::NotJson) {
                if key == "definition" {
                    usable.definition = Some(path.to_path_buf());
                } else {
                    usable.settings.push(path.to_path_buf());
                }
            }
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
        self.cura_parents(&usable, items);
    }

    fn presets(&self, printers: &[&Printer], installed: bool, items: &mut Vec<Item>) {
        if printers.is_empty() {
            return;
        }
        let source = self.source(printers, installed);
        for printer in printers {
            for kind in Kind::ALL {
                let Some(wanted) = kind.configured(printer) else {
                    continue;
                };
                let id = (self.public)(&printer.id);
                let key = format!("{}_profile", kind.name());
                let setting = format!("{key} of printer {id}");
                let (result, message) = match &source {
                    Source::Unknown(reason) => (Outcome::CannotTell, (self.public)(reason)),
                    Source::Orca(kinds) => match kinds.iter().find(|(of, _)| *of == kind) {
                        Some((_, Ok(names))) => self.orca(names, wanted, &setting),
                        Some((_, Err((result, reason)))) => (*result, (self.public)(reason)),
                        None => (Outcome::CannotTell, String::new()),
                    },
                    Source::Prusa(report) => self.prusa(report.listed(kind, &printer.id), &setting),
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

    fn source(&self, printers: &[&Printer], installed: bool) -> Source {
        // Without a data folder setting, the folder depends on which program is installed.
        if !installed && self.config.datadir.is_none() {
            return Source::Unknown(format!(
                "The preset folder depends on the program, which was not found. Fix {}.path first.",
                self.key
            ));
        }
        if self.config.kind != "orcaslicer" {
            let report = profiles::report(self.name, self.config, printers, None);
            return Source::Prusa(Box::new(report));
        }
        let root = match profiles::data_folder(self.name, self.config) {
            Ok(root) => root,
            Err(reason) => return Source::Unknown(reason),
        };
        Source::Orca(
            Kind::ALL
                .into_iter()
                .filter(|kind| printers.iter().any(|p| kind.configured(p).is_some()))
                .map(|kind| (kind, self.catalog(&root, kind)))
                .collect(),
        )
    }

    fn catalog(&self, root: &Path, kind: Kind) -> Catalog {
        let category = kind.orca_category();
        let searched = super::searched(root, category);
        let mut total_bytes = 0;
        match super::catalog(root, category, &mut total_bytes, &searched) {
            Ok(catalog) => Ok(Orca {
                catalog,
                category,
                searched,
                total_bytes,
            }),
            Err(message) => Err(refusal(message)),
        }
    }

    fn orca(&self, names: &Orca, wanted: &str, setting: &str) -> (Outcome, String) {
        let datadir = format!("{}.datadir", self.key);
        let found = super::resolve(
            &names.catalog,
            names.category,
            wanted,
            &names.searched,
            names.total_bytes,
        );
        let error = match found {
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
        let (result, message) = refusal(error);
        (result, (self.public)(&message))
    }

    fn prusa(&self, listed: Result<Listed<'_>, &str>, setting: &str) -> (Outcome, String) {
        let datadir = format!("{}.datadir", self.key);
        match listed {
            Err(reason) => (Outcome::CannotTell, (self.public)(reason)),
            Ok(Listed::Present) => (Outcome::Found, String::new()),
            Ok(Listed::NotFound) => (
                Outcome::Missing,
                format!("No PrusaSlicer preset has this name. Run `dutchman-print profiles` to list the names and change {setting}, or set {datadir} to the slicer's data folder."),
            ),
            Ok(Listed::NotChecked { renamed_to, linked }) => {
                let message = if !renamed_to.is_empty() {
                    let new: Vec<_> = renamed_to.iter().map(|name| (self.public)(name)).collect();
                    format!(
                        "This is an old name of a built-in preset. Set {setting} to \"{}\".",
                        new.join("\" or \"")
                    )
                } else if linked {
                    format!("Links in your preset folder are not followed, so it may be there. Look for it in PrusaSlicer; if it is not there, change {setting}.")
                } else {
                    format!("It may be a built-in preset that Print could not read. Run `dutchman-print profiles` to see why, or change {setting}.")
                };
                (Outcome::CannotTell, message)
            }
        }
    }
}

/// A preset lookup that failed for more than a missing name, in preparation's own words.
fn refusal(message: String) -> (Outcome, String) {
    if super::unreadable(&message) {
        (
            Outcome::CannotTell,
            format!("The presets cannot all be read. {message}"),
        )
    } else {
        (
            Outcome::Refused,
            format!("A job would be refused: {message}"),
        )
    }
}
