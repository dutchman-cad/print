//! Preset names installed for the configured slicers, read from their data folders.
//! No slicer is run; the one preset setting that leaves this module is a printer's model, for `init`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{vendor, Config as SlicerConfig, MAX_PRESET_ENTRIES};
use crate::config::{Config, Printer};

/// Follows a name that preparation could not choose by.
pub(crate) const DUPLICATE: &str = "  (more than one preset has this name, so rename one)";
/// The same for a name only built-in presets have, which cannot be renamed.
pub(crate) const DUPLICATE_BUILT_IN: &str =
    "  (more than one preset has this name, so preparation cannot choose)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Printer,
    Print,
    Filament,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Printer, Self::Print, Self::Filament];

    /// Also PrusaSlicer's preset folder name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Printer => "printer",
            Self::Print => "print",
            Self::Filament => "filament",
        }
    }

    fn orca_category(self) -> &'static str {
        match self {
            Self::Printer => "machine",
            Self::Print => "process",
            Self::Filament => "filament",
        }
    }

    fn configured(self, printer: &Printer) -> Option<&str> {
        match self {
            Self::Printer => printer.printer_profile.as_deref(),
            Self::Print => printer.print_profile.as_deref(),
            Self::Filament => printer.filament_profile.as_deref(),
        }
    }
}

#[derive(Serialize)]
pub struct Report {
    slicers: Vec<SlicerReport>,
}

#[derive(Serialize)]
struct SlicerReport {
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    system_presets_listed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    presets: Vec<Preset>,
    /// One line for each part of the built-in presets that could not be read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notices: Vec<String>,
    /// Configured names that no installed preset has.
    not_found: Vec<Configured>,
    /// Configured names that are no listed preset, where some presets may be unread.
    not_checked: Vec<Configured>,
}

#[derive(Serialize)]
struct Preset {
    kind: Kind,
    name: String,
    printers: Vec<String>,
    /// More than one preset has this name, so preparation cannot choose one.
    duplicate: bool,
    /// A preset the user saved has this name.
    own: bool,
    /// A preset that came with the slicer or a vendor bundle has this name.
    built_in: bool,
    /// Whether a built-in PrusaSlicer filament is enabled there. Absent where not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
}

/// What the presets of one name have in common.
#[derive(Default)]
struct Found {
    count: usize,
    /// Every one of them is a base preset.
    base: bool,
    own: bool,
    built_in: bool,
}

#[derive(Serialize)]
struct Configured {
    kind: Kind,
    name: String,
    printers: Vec<String>,
    /// Built-in presets that list this name as an old one of theirs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    renamed_to: Vec<String>,
}

/// A note about the listing itself. No printer is involved, so it isn't a not-sent message.
fn note(kind: &str) -> &'static str {
    if kind == "cura" {
        "Cura uses settings files, not preset names. Set slicer.definition and slicer.settings."
    } else {
        "Built-in printer and print presets are listed whether or not they are enabled in PrusaSlicer."
    }
}

/// Lists the presets of every configured slicer, or of the one named.
pub fn list(config: &Config, slicer: Option<&str>, kind: Option<Kind>) -> Result<Report, String> {
    let configured: Vec<(&str, &SlicerConfig)> = config
        .slicer
        .iter()
        .map(|s| ("slicer", s))
        .chain(config.slicers.iter().map(|(name, s)| (name.as_str(), s)))
        .collect();
    if configured.is_empty() {
        return Err(
            "No slicer is configured. Add [slicers.<name>] or [slicer] to the config.".into(),
        );
    }
    let selected: Vec<_> = configured
        .iter()
        .filter(|(name, _)| slicer.is_none_or(|wanted| wanted == *name))
        .collect();
    if selected.is_empty() {
        let names: Vec<_> = configured.iter().map(|(name, _)| clean(name)).collect();
        return Err(format!(
            "No slicer named \"{}\" is configured. Use one of: {}.",
            crate::terminal_line(slicer.unwrap_or_default()),
            names.join(", ")
        ));
    }
    let slicers = selected
        .into_iter()
        .map(|(name, slicer)| one(config, name, slicer, kind))
        .collect();
    Ok(Report { slicers })
}

fn one(config: &Config, name: &str, slicer: &SlicerConfig, kind: Option<Kind>) -> SlicerReport {
    let mut report = SlicerReport {
        name: clean(name),
        kind: slicer.kind.clone(),
        folder: None,
        system_presets_listed: slicer.kind == "orcaslicer",
        note: None,
        error: None,
        presets: Vec::new(),
        notices: Vec::new(),
        not_found: Vec::new(),
        not_checked: Vec::new(),
    };
    match slicer.kind.as_str() {
        "cura" => {
            report.note = Some(note("cura"));
            return report;
        }
        "prusaslicer" => {
            report.system_presets_listed = true;
            report.note = Some(note("prusaslicer"));
        }
        _ => (),
    }
    // The printers preparation would send to this slicer.
    let printers: Vec<&Printer> = config
        .printers
        .iter()
        .filter(|printer| !crate::config::sliceless(printer))
        .filter(|printer| {
            config
                .slicer_for(printer)
                .is_ok_and(|selected| std::ptr::eq(selected, slicer))
        })
        .collect();
    if let Err(error) = fill(&mut report, name, slicer, &printers, kind) {
        report.error = Some(crate::terminal_line(&error));
        report.presets.clear();
        report.not_found.clear();
        report.not_checked.clear();
    }
    report
}

fn fill(
    report: &mut SlicerReport,
    name: &str,
    slicer: &SlicerConfig,
    printers: &[&Printer],
    only: Option<Kind>,
) -> Result<(), String> {
    let root = data_root(name, slicer)?;
    report.folder = Some(crate::terminal_line(&root.display().to_string()));
    let orca = slicer.kind == "orcaslicer";
    let installed = (!orca).then(|| vendor::read(&root));
    for kind in Kind::ALL {
        if only.is_some_and(|only| only != kind) {
            continue;
        }
        let names = listed(&root, orca, kind, installed.as_ref())?;
        let enabled = installed
            .as_ref()
            .filter(|_| kind == Kind::Filament)
            .and_then(|installed| installed.enabled_filaments.as_ref());
        let mut used: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for printer in printers {
            if let Some(wanted) = kind.configured(printer) {
                used.entry(wanted).or_default().push(printer.id.clone());
            }
        }
        for (preset, found) in &names {
            let printers = used.remove(preset.as_str()).unwrap_or_default();
            // A base preset is shown only when the config names it.
            if found.base && printers.is_empty() {
                continue;
            }
            let Some(shown) = listed_name(preset) else {
                continue;
            };
            report.presets.push(Preset {
                kind,
                name: shown,
                printers,
                duplicate: found.count > 1,
                own: found.own,
                built_in: found.built_in,
                enabled: enabled
                    .filter(|_| !found.own)
                    .map(|enabled| enabled.contains(preset)),
            });
        }
        let complete = installed
            .as_ref()
            .is_none_or(|installed| installed.complete);
        for (preset, printers) in used {
            let renamed_to: Vec<String> = installed
                .iter()
                .flat_map(|installed| &installed.renamed)
                .filter(|renamed| renamed.kind == kind && renamed.old == preset)
                .map(|renamed| clean(&renamed.new))
                .filter(|new| new.len() <= 256)
                .take(8)
                .collect();
            // Whether PrusaSlicer still accepts an old name is not known.
            let list = if complete && renamed_to.is_empty() {
                &mut report.not_found
            } else {
                &mut report.not_checked
            };
            list.push(Configured {
                kind,
                name: clean(preset),
                printers,
                renamed_to,
            });
        }
    }
    if let Some(installed) = installed {
        report.notices = installed.notices;
        let unmarked = installed.enabled_filaments.is_none()
            && report
                .presets
                .iter()
                .any(|preset| preset.kind == Kind::Filament && preset.built_in);
        if unmarked {
            report.notices.push(
                "PrusaSlicer.ini lists no enabled filaments, so built-in filaments are not marked."
                    .into(),
            );
        }
    }
    Ok(())
}

/// The presets of one kind by name: the user's own and, from `installed`, the built-in ones.
fn listed(
    root: &Path,
    orca: bool,
    kind: Kind,
    installed: Option<&vendor::Installed>,
) -> Result<BTreeMap<String, Found>, String> {
    // Name, whether it is a base preset, and whether it is built in.
    let presets: Vec<(String, bool, bool)> = if orca {
        orca_names(root, kind)?
    } else {
        let own = prusa_names(root, kind)?
            .into_iter()
            .map(|(name, base)| (name, base, false));
        let built_in = installed
            .iter()
            .flat_map(|installed| &installed.presets)
            .filter(|(of, _)| *of == kind)
            .map(|(_, name)| (name.clone(), false, true));
        own.chain(built_in).collect()
    };
    let mut names: BTreeMap<String, Found> = BTreeMap::new();
    for (preset, base, built_in) in presets {
        let entry = names.entry(preset).or_insert_with(|| Found {
            base: true,
            ..Found::default()
        });
        entry.count = entry.count.saturating_add(1);
        entry.base &= base;
        entry.own |= !built_in;
        entry.built_in |= built_in;
    }
    Ok(names)
}

/// The name as it is listed, or none when it cannot be shown.
fn listed_name(preset: &str) -> Option<String> {
    Some(clean(preset)).filter(|shown| !shown.is_empty() && shown.len() <= 256)
}

/// The data folder `init` offers names from. Vendor bundles are read once, for all three kinds.
pub(crate) struct Offer {
    root: PathBuf,
    orca: bool,
    installed: Option<vendor::Installed>,
}

/// The names of one kind that `init` offers.
pub(crate) struct Installed {
    pub(crate) folder: String,
    /// Every preset file that could hold a name of this kind was read.
    pub(crate) complete: bool,
    pub(crate) names: Vec<InstalledName>,
    /// Old names, each with the built-in preset that has it now.
    pub(crate) renamed: Vec<(String, String)>,
}

pub(crate) struct InstalledName {
    /// The name as the slicer has it, which can hold control characters.
    pub(crate) raw: String,
    pub(crate) shown: String,
    pub(crate) duplicate: bool,
    /// A preset the user saved has this name.
    pub(crate) own: bool,
    /// A built-in filament that PrusaSlicer lists as enabled, or as not enabled.
    pub(crate) enabled: Option<bool>,
}

impl Offer {
    /// `name` is the slicer's `[slicers.<name>]` table, or `slicer`.
    pub(crate) fn open(name: &str, slicer: &SlicerConfig) -> Result<Self, String> {
        let root = data_root(name, slicer)?;
        let orca = slicer.kind == "orcaslicer";
        let installed = (!orca).then(|| vendor::read(&root));
        Ok(Self {
            root,
            orca,
            installed,
        })
    }

    /// The `printer_model` of a PrusaSlicer printer preset, where its files give one clearly.
    pub(crate) fn printer_model(&self, preset: &str) -> Option<String> {
        // A linked preset folder is skipped, so an own preset of this name would be missed.
        let folder = self.root.join(Kind::Printer.name());
        if self.orca || std::fs::symlink_metadata(folder).is_ok_and(|m| m.file_type().is_symlink())
        {
            return None;
        }
        let own = prusa_names(&self.root, Kind::Printer)
            .ok()?
            .iter()
            .any(|(name, _)| name == preset);
        super::printer_model::read(&self.root, preset, own)
    }

    /// The presets `profiles` would list for a slicer whose config names none of them.
    pub(crate) fn presets(&self, kind: Kind) -> Result<Installed, String> {
        let installed = self.installed.as_ref();
        let enabled = installed
            .filter(|_| kind == Kind::Filament)
            .and_then(|installed| installed.enabled_filaments.as_ref());
        let names = listed(&self.root, self.orca, kind, installed)?
            .into_iter()
            .filter(|(_, found)| !found.base)
            .filter_map(|(raw, found)| {
                Some(InstalledName {
                    shown: listed_name(&raw)?,
                    duplicate: found.count > 1,
                    own: found.own,
                    enabled: enabled
                        .filter(|_| !found.own)
                        .map(|enabled| enabled.contains(&raw)),
                    raw,
                })
            })
            .collect();
        // A linked preset folder is skipped, so the user's own names are then not known.
        let linked = !self.orca
            && std::fs::symlink_metadata(self.root.join(kind.name()))
                .is_ok_and(|m| m.file_type().is_symlink());
        let renamed = installed
            .iter()
            .flat_map(|installed| &installed.renamed)
            .filter(|renamed| renamed.kind == kind)
            .map(|renamed| (renamed.old.clone(), renamed.new.clone()))
            .collect();
        Ok(Installed {
            folder: crate::terminal_line(&self.root.display().to_string()),
            complete: !linked && installed.is_none_or(|installed| installed.complete),
            names,
            renamed,
        })
    }
}

/// The folder preparation would use, found without running the slicer.
fn data_root(name: &str, slicer: &SlicerConfig) -> Result<PathBuf, String> {
    let orca = slicer.kind == "orcaslicer";
    let app = if orca { "OrcaSlicer" } else { "PrusaSlicer" };
    let setting = if name == "slicer" {
        "slicer.datadir".to_string()
    } else {
        format!("datadir in [slicers.{}]", clean(name))
    };
    let root = slicer
        .datadir
        .clone()
        .or_else(|| {
            let executable = super::executable(slicer).ok();
            let executable = executable.as_deref().unwrap_or(Path::new(""));
            if orca {
                return super::orca_data_folder(executable);
            }
            #[cfg(target_os = "linux")]
            if let Some(folder) =
                super::flatpak_data_folder(executable, &["com.prusa3d.PrusaSlicer"], app)
            {
                return Some(folder);
            }
            super::data_folder(app)
        })
        .ok_or_else(|| format!("Cannot find {app} data. Set {setting}."))?;
    let root = super::absolute(&root)?;
    if !root.is_dir() {
        return Err(format!(
            "No {app} data folder at {}. Set {setting} to the slicer's data folder.",
            root.display()
        ));
    }
    Ok(root)
}

fn orca_names(root: &Path, kind: Kind) -> Result<Vec<(String, bool, bool)>, String> {
    let category = kind.orca_category();
    let searched = format!(
        "{} and {} (category {category})",
        root.join("user").display(),
        root.join("system").display()
    );
    Ok(super::catalog(root, category, &mut 0, &searched)?
        .into_iter()
        .map(|entry| {
            let built_in = entry.path.starts_with(root.join("system"));
            (entry.name, entry.base, built_in)
        })
        .collect())
}

/// User presets are `.ini` files named after the preset. Listing them never reads their contents.
fn prusa_names(root: &Path, kind: Kind) -> Result<Vec<(String, bool)>, String> {
    let folder = root.join(kind.name());
    let mut names = Vec::new();
    if std::fs::symlink_metadata(&folder).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(names);
    }
    let failed = |e: std::io::Error| {
        format!(
            "Cannot list PrusaSlicer presets in {}: {e}",
            folder.display()
        )
    };
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(names),
        Err(e) => return Err(failed(e)),
    };
    for (index, entry) in entries.enumerate() {
        if index >= MAX_PRESET_ENTRIES {
            return Err(format!(
                "Too many PrusaSlicer preset files in {}.",
                folder.display()
            ));
        }
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        if !entry.file_type().map_err(failed)?.is_file()
            || path
                .extension()
                .is_none_or(|e| !e.eq_ignore_ascii_case("ini"))
        {
            continue;
        }
        if let Some(name) = path.file_stem().and_then(|name| name.to_str()) {
            names.push((name.to_string(), false));
        }
    }
    Ok(names)
}

fn clean(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

impl Report {
    pub fn failed(&self) -> bool {
        self.slicers.iter().any(|slicer| slicer.error.is_some())
    }

    pub fn text(&self) -> String {
        let mut text = String::new();
        for slicer in &self.slicers {
            text.push_str(&format!("{} ({})", slicer.name, slicer.kind));
            if let Some(folder) = &slicer.folder {
                text.push_str(&format!(", presets in {folder}"));
            }
            text.push('\n');
            if let Some(note) = slicer.note {
                text.push_str(&format!("  {note}\n"));
            }
            for notice in &slicer.notices {
                text.push_str(&format!("  {notice}\n"));
            }
            if let Some(error) = &slicer.error {
                text.push_str(&format!("  {error}\n"));
                continue;
            }
            for kind in Kind::ALL {
                let mut presets = slicer.presets.iter().filter(|p| p.kind == kind).peekable();
                if presets.peek().is_none() {
                    continue;
                }
                text.push_str(&format!("  {} presets:\n", kind.name()));
                for preset in presets {
                    let source = match (preset.own, preset.built_in) {
                        (true, true) => "own and built-in",
                        (false, true) => "built-in",
                        _ => "own",
                    };
                    text.push_str(&format!("    {}  ({source})", preset.name));
                    if !preset.printers.is_empty() {
                        text.push_str(&format!("  [used by {}]", preset.printers.join(", ")));
                    }
                    if preset.enabled == Some(false) {
                        text.push_str("  (not enabled in PrusaSlicer)");
                    }
                    if preset.duplicate {
                        text.push_str(if preset.own {
                            DUPLICATE
                        } else {
                            DUPLICATE_BUILT_IN
                        });
                    }
                    text.push('\n');
                }
            }
            for (heading, names) in [
                ("Configured but not found", &slicer.not_found),
                (
                    "Configured, not a user preset (may be a system preset)",
                    &slicer.not_checked,
                ),
            ] {
                if names.is_empty() {
                    continue;
                }
                text.push_str(&format!("  {heading}:\n"));
                for missing in names {
                    text.push_str(&format!(
                        "    {} preset \"{}\"  [used by {}]\n",
                        missing.kind.name(),
                        missing.name,
                        missing.printers.join(", ")
                    ));
                    if !missing.renamed_to.is_empty() {
                        text.push_str(&format!(
                            "      This is an old name. Set the {} preset to \"{}\".\n",
                            missing.kind.name(),
                            missing.renamed_to.join("\" or \"")
                        ));
                    }
                }
            }
            if slicer.note != Some(note("cura"))
                && slicer.presets.is_empty()
                && slicer.not_found.is_empty()
                && slicer.not_checked.is_empty()
            {
                text.push_str("  No presets found.\n");
            }
        }
        text
    }
}
