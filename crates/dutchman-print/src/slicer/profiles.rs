//! Preset names installed for the configured slicers, read from their data folders.
//! No slicer is run and no preset setting leaves this module.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Config as SlicerConfig, MAX_PRESET_ENTRIES};
use crate::config::{Config, Printer};

/// Follows a name that preparation could not choose by.
pub(crate) const DUPLICATE: &str = "  (more than one preset has this name; rename one)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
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
    /// Configured names that no installed preset has.
    not_found: Vec<Configured>,
    /// Configured names that are no user preset, where system presets are not listed.
    not_checked: Vec<Configured>,
}

#[derive(Serialize)]
struct Preset {
    kind: Kind,
    name: String,
    printers: Vec<String>,
    /// More than one preset has this name, so preparation cannot choose one.
    duplicate: bool,
}

#[derive(Serialize)]
struct Configured {
    kind: Kind,
    name: String,
    printers: Vec<String>,
}

/// A note about the listing itself. No printer is involved, so it isn't a not-sent message.
fn note(kind: &str) -> &'static str {
    if kind == "cura" {
        "Cura uses settings files, not preset names. Set slicer.definition and slicer.settings."
    } else {
        "PrusaSlicer system presets are not listed yet; these are user presets."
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
        not_found: Vec::new(),
        not_checked: Vec::new(),
    };
    match slicer.kind.as_str() {
        "cura" => {
            report.note = Some(note("cura"));
            return report;
        }
        "prusaslicer" => report.note = Some(note("prusaslicer")),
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
    for kind in Kind::ALL {
        if only.is_some_and(|only| only != kind) {
            continue;
        }
        let names = counted(&root, orca, kind)?;
        let mut used: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for printer in printers {
            if let Some(wanted) = kind.configured(printer) {
                used.entry(wanted).or_default().push(printer.id.clone());
            }
        }
        for (preset, (count, base)) in &names {
            let printers = used.remove(preset.as_str()).unwrap_or_default();
            // A base preset is shown only when the config names it.
            if *base && printers.is_empty() {
                continue;
            }
            let Some(shown) = listed_name(preset) else {
                continue;
            };
            report.presets.push(Preset {
                kind,
                name: shown,
                printers,
                duplicate: *count > 1,
            });
        }
        let missing = used.into_iter().map(|(preset, printers)| Configured {
            kind,
            name: clean(preset),
            printers,
        });
        if orca {
            report.not_found.extend(missing);
        } else {
            report.not_checked.extend(missing);
        }
    }
    Ok(())
}

/// Each name with how many presets have it and whether all of them are base presets.
fn counted(root: &Path, orca: bool, kind: Kind) -> Result<BTreeMap<String, (usize, bool)>, String> {
    let mut names = BTreeMap::new();
    for (preset, base) in if orca {
        orca_names(root, kind)?
    } else {
        prusa_names(root, kind)?
    } {
        let entry = names.entry(preset).or_insert((0, true));
        entry.0 += 1;
        entry.1 &= base;
    }
    Ok(names)
}

/// The name as it is listed, or none when it cannot be shown.
fn listed_name(preset: &str) -> Option<String> {
    Some(clean(preset)).filter(|shown| !shown.is_empty() && shown.len() <= 256)
}

/// The names of one kind that `init` offers.
pub(crate) struct Installed {
    pub(crate) folder: String,
    pub(crate) names: Vec<InstalledName>,
}

pub(crate) struct InstalledName {
    /// The name as the slicer has it, which can hold control characters.
    pub(crate) raw: String,
    pub(crate) shown: String,
    pub(crate) duplicate: bool,
}

/// The presets `profiles` would list for a slicer whose config names none of them. `name` is
/// its `[slicers.<name>]` table, or `slicer`.
pub(crate) fn installed(
    name: &str,
    slicer: &SlicerConfig,
    kind: Kind,
) -> Result<Installed, String> {
    let root = data_root(name, slicer)?;
    let names = counted(&root, slicer.kind == "orcaslicer", kind)?
        .into_iter()
        .filter(|(_, (_, base))| !base)
        .filter_map(|(raw, (count, _))| {
            Some(InstalledName {
                shown: listed_name(&raw)?,
                raw,
                duplicate: count > 1,
            })
        })
        .collect();
    Ok(Installed {
        folder: crate::terminal_line(&root.display().to_string()),
        names,
    })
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

fn orca_names(root: &Path, kind: Kind) -> Result<Vec<(String, bool)>, String> {
    let category = kind.orca_category();
    let searched = format!(
        "{} and {} (category {category})",
        root.join("user").display(),
        root.join("system").display()
    );
    Ok(super::catalog(root, category, &mut 0, &searched)?
        .into_iter()
        .map(|entry| (entry.name, entry.base))
        .collect())
}

/// User presets are `.ini` files named after the preset. Their contents are never read.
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
                    text.push_str(&format!("    {}", preset.name));
                    if !preset.printers.is_empty() {
                        text.push_str(&format!("  [used by {}]", preset.printers.join(", ")));
                    }
                    if preset.duplicate {
                        text.push_str(DUPLICATE);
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
