//! Names of the built-in presets installed in a PrusaSlicer data folder, and which filaments
//! are enabled there. Only section names, `renamed_from` and the `[filaments]` list are read:
//! inheritance is not resolved and no preset setting is kept. `printer_model` reads one printer
//! preset's model with the same file limits.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};

use super::profiles::Kind;
use super::MAX_PRESET_ENTRIES;

/// Vendor bundles are a few MiB.
pub(super) const MAX_BUNDLE_BYTES: u64 = 32 << 20;
pub(super) const MAX_TOTAL_BYTES: u64 = 128 << 20;
pub(super) const MAX_SETTINGS_BYTES: u64 = 4 << 20;
/// Longer lines hold settings, never a preset name, and are passed over.
const MAX_LINE_BYTES: usize = 4096;
pub(super) const MAX_NAMES: usize = 20000;

pub(super) struct Installed {
    /// One entry for each bundle that has the name.
    pub(super) presets: Vec<(Kind, String)>,
    /// Old names from `renamed_from`, each with the preset that has it.
    pub(super) renamed: BTreeSet<Renamed>,
    /// `None` when `PrusaSlicer.ini` does not say which filaments are enabled.
    pub(super) enabled_filaments: Option<BTreeSet<String>>,
    /// At least one bundle was read and none was skipped.
    pub(super) complete: bool,
    /// One line for each thing that could not be read.
    pub(super) notices: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Renamed {
    pub(super) kind: Kind,
    pub(super) old: String,
    pub(super) new: String,
}

#[derive(Default)]
struct Bundle {
    names: BTreeSet<(Kind, String)>,
    renamed: BTreeSet<Renamed>,
}

pub(super) fn read(root: &Path) -> Installed {
    let mut installed = Installed {
        presets: Vec::new(),
        renamed: BTreeSet::new(),
        enabled_filaments: None,
        complete: false,
        notices: Vec::new(),
    };
    match enabled_filaments(&root.join("PrusaSlicer.ini")) {
        Ok(enabled) => installed.enabled_filaments = enabled,
        Err(why) => installed
            .notices
            .push(format!("Cannot read PrusaSlicer.ini: {why}.")),
    }
    let folder = root.join("vendor");
    let bundles = match bundles(&folder) {
        Ok(bundles) => bundles,
        Err(why) => {
            installed.notices.push(format!(
                "No built-in presets listed from {}: {why}.",
                crate::terminal_line(&folder.display().to_string())
            ));
            return installed;
        }
    };
    let mut total = 0u64;
    let mut read = 0usize;
    let mut skipped = false;
    for path in bundles {
        let room = MAX_NAMES.saturating_sub(installed.presets.len());
        let renamed_room = MAX_NAMES.saturating_sub(installed.renamed.len());
        match bundle(&path, room, renamed_room, &mut total) {
            Ok(found) => {
                read = read.saturating_add(1);
                installed.presets.extend(found.names);
                installed.renamed.extend(found.renamed);
            }
            Err(why) => {
                skipped = true;
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                installed.notices.push(format!(
                    "Skipped vendor bundle {}: {why}.",
                    crate::terminal_line(&file)
                ));
            }
        }
    }
    if read == 0 && !skipped {
        installed.notices.push(format!(
            "No built-in presets: there is no vendor bundle in {}. Finish PrusaSlicer's setup \
             to install your printer's presets, then list again.",
            crate::terminal_line(&folder.display().to_string())
        ));
    }
    installed.complete = read > 0 && !skipped;
    installed
}

/// The `.ini` files and links directly in the vendor folder, in name order.
pub(super) fn bundles(folder: &Path) -> Result<Vec<PathBuf>, String> {
    match std::fs::symlink_metadata(folder) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err("it is a link, and links are not followed".into())
        }
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("the folder does not exist. Finish PrusaSlicer's setup to create it".into())
        }
        Err(e) => return Err(e.to_string()),
    }
    let mut bundles = Vec::new();
    for (index, entry) in std::fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .enumerate()
    {
        if index >= MAX_PRESET_ENTRIES {
            return Err("it has too many files".into());
        }
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
        {
            bundles.push(path);
        }
    }
    bundles.sort();
    Ok(bundles)
}

/// Opens a regular file of at most `limit` bytes. Links are not followed.
pub(super) fn open(path: &Path, limit: u64) -> Result<(File, u64), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.file_type().is_file() {
        return Err("it is a link or not a regular file".into());
    }
    if metadata.len() > limit {
        return Err(format!("it is larger than {} MiB", limit >> 20));
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    Ok((file, metadata.len()))
}

/// Calls `each` with every line of at most `MAX_LINE_BYTES`, without holding the file.
pub(super) fn lines(
    mut reader: impl BufRead,
    mut each: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut line = Vec::new();
    let mut long = false;
    let mut first = true;
    loop {
        let buffer = reader.fill_buf().map_err(|e| e.to_string())?;
        let end = buffer.is_empty();
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let part = newline.and_then(|at| buffer.get(..at)).unwrap_or(buffer);
        if line.len().saturating_add(part.len()) > MAX_LINE_BYTES {
            long = true;
        } else {
            line.extend_from_slice(part);
        }
        let used = newline.map_or(buffer.len(), |at| at.saturating_add(1));
        reader.consume(used);
        if newline.is_some() || end {
            // A line that is not UTF-8 names no preset Dutchman could pass on.
            if let (false, Ok(text)) = (long, std::str::from_utf8(&line)) {
                let text = if first {
                    text.trim_start_matches('\u{feff}')
                } else {
                    text
                };
                each(text.trim())?;
            }
            line.clear();
            long = false;
            first = false;
        }
        if end {
            return Ok(());
        }
    }
}

pub(super) fn section(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.strip_suffix(']')
}

/// The names in a `renamed_from` value: separated by `;`, each possibly quoted.
fn old_names(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(';')
        .map(|name| name.trim().trim_matches('"').trim())
        .filter(|name| !name.is_empty())
}

/// The selectable preset names of one bundle. `*name*` sections are templates.
fn bundle(
    path: &Path,
    room: usize,
    renamed_room: usize,
    total: &mut u64,
) -> Result<Bundle, String> {
    let (file, length) = open(path, MAX_BUNDLE_BYTES)?;
    *total = total.saturating_add(length);
    if *total > MAX_TOTAL_BYTES {
        return Err(format!(
            "the bundles together are larger than {} MiB",
            MAX_TOTAL_BYTES >> 20
        ));
    }
    let mut found = Bundle::default();
    // The selectable preset whose section is being read.
    let mut current: Option<(Kind, String)> = None;
    // The limit holds even if the file grows while it is read.
    lines(BufReader::new(file.take(MAX_BUNDLE_BYTES)), |line| {
        if line.starts_with('[') {
            current = section(line).and_then(preset);
            if let Some(preset) = &current {
                found.names.insert(preset.clone());
                if found.names.len() > room {
                    return Err(format!("there are more than {MAX_NAMES} preset names"));
                }
            }
            return Ok(());
        }
        let (Some((kind, new)), Some((key, value))) = (&current, line.split_once('=')) else {
            return Ok(());
        };
        if key.trim() != "renamed_from" {
            return Ok(());
        }
        for old in old_names(value) {
            found.renamed.insert(Renamed {
                kind: *kind,
                old: old.to_string(),
                new: new.clone(),
            });
            if found.renamed.len() > renamed_room {
                return Err(format!("there are more than {MAX_NAMES} old preset names"));
            }
        }
        Ok(())
    })?;
    Ok(found)
}

/// The kind and name of a selectable preset's section.
fn preset(section: &str) -> Option<(Kind, String)> {
    let (prefix, name) = section.split_once(':')?;
    let kind = match prefix {
        "printer" => Kind::Printer,
        "print" => Kind::Print,
        "filament" => Kind::Filament,
        _ => return None,
    };
    let name = name.trim();
    let template = name.len() > 1 && name.starts_with('*') && name.ends_with('*');
    (!name.is_empty() && !template).then(|| (kind, name.to_string()))
}

/// The names in the `[filaments]` section, one `name = 1` line each.
fn enabled_filaments(path: &Path) -> Result<Option<BTreeSet<String>>, String> {
    if std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let (file, _) = open(path, MAX_SETTINGS_BYTES)?;
    let mut inside = false;
    let mut names = BTreeSet::new();
    lines(BufReader::new(file.take(MAX_SETTINGS_BYTES)), |line| {
        if line.starts_with('[') {
            inside = section(line) == Some("filaments");
        } else if inside && !line.starts_with('#') {
            if let Some((name, value)) = line.rsplit_once('=') {
                if value.trim() != "0" && names.len() < MAX_NAMES {
                    names.insert(name.trim().to_string());
                }
            }
        }
        Ok(())
    })?;
    Ok((!names.is_empty()).then_some(names))
}
