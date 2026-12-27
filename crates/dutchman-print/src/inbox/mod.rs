//! Opt-in watched folders. Files become waiting queue jobs, never machine actions.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

pub const MAX_FOLDERS: usize = 8;
pub(crate) const MAX_FILES: usize = 256;
pub(crate) const MAX_RECORDS: usize = 1024;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    pub path: PathBuf,
    pub printer: String,
    pub printer_profile: Option<String>,
    pub print_profile: Option<String>,
    pub filament_profile: Option<String>,
    pub copies: Option<usize>,
    #[serde(default)]
    pub done: Done,
}
#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Done {
    #[default]
    Move,
    Keep,
}

/// Paths are never serialized: HTTP reports use a config-order number and a folder name.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub folder: usize,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_look: Option<u64>,
    pub waiting: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_reasons: Vec<Refusal>,
    pub queued: Vec<String>,
    pub refused: Vec<Refusal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Refusal {
    pub name: String,
    pub reason: String,
}

pub(crate) fn validate(config: &crate::config::Config) -> Result<(), String> {
    if config.folders.len() > MAX_FOLDERS {
        return Err("Use at most 8 watched folders.".into());
    }
    let mut paths = HashSet::new();
    for folder in &config.folders {
        if !folder.path.is_absolute()
            || folder
                .path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            || !paths.insert(folder.path.clone())
        {
            return Err(
                "Use a different absolute path without dot components for each watched folder."
                    .into(),
            );
        }
        if folder.printer != "any" && !config.printers.iter().any(|p| p.id == folder.printer) {
            return Err("Choose a configured printer or any for each watched folder.".into());
        }
        if config.printers.is_empty() || !(1..=100).contains(&folder.copies.unwrap_or(1)) {
            return Err("Watched folders need a printer and 1 to 100 copies.".into());
        }
        for profile in [
            &folder.printer_profile,
            &folder.print_profile,
            &folder.filament_profile,
        ]
        .into_iter()
        .flatten()
        {
            crate::backend::validate_profile_name(profile)?;
            if profile.len() > 256 {
                return Err("Use profile names of at most 256 bytes for watched folders.".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn outside_data(path: &Path, data: &Path) -> Result<(), String> {
    let folder = std::fs::canonicalize(path)
        .map_err(|_| "Cannot open the watched folder. Restore it and check its permissions.")?;
    let data = std::fs::canonicalize(data)
        .map_err(|_| "Cannot check the data folder. Restore it and check its permissions.")?;
    if folder.starts_with(&data) || data.starts_with(&folder) {
        return Err(
            "Keep watched folders separate from the private data folder, including its parents."
                .into(),
        );
    }
    Ok(())
}

/// Local-only checks. Runtime checks happen on each folder's isolated filesystem thread.
pub(crate) fn inspect(config: &crate::config::Config) -> (Vec<String>, Vec<String>) {
    let mut messages = Vec::new();
    let mut notes = Vec::new();
    let mut seen = HashSet::new();
    let data = std::env::var_os("DUTCHMAN_PRINT_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::StorageConfig::default().data_dir);
    for (index, folder) in config.folders.iter().enumerate() {
        let note = |text: &str| format!("Watched folder {}: {text}", index + 1);
        match std::fs::canonicalize(&folder.path) {
            Ok(path) if !seen.insert(path.clone()) => {
                messages.push(note("This folder is listed twice. Keep one entry."))
            }
            Ok(path) => {
                if !folder.path.is_dir() || io::directory(&path).is_err() {
                    messages.push(note(
                        "Cannot read the resolved folder. Restore it and check its permissions.",
                    ));
                }
                if data.exists() {
                    if let Err(message) = outside_data(&folder.path, &data) {
                        messages.push(note(&message));
                    }
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    if std::fs::metadata(&folder.path)
                        .is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
                    {
                        notes.push(note("Other users can access this folder. Anyone who can write here can add jobs, but cannot start them. Restrict its permissions if that is not intended."));
                    }
                }
                #[cfg(not(unix))]
                notes.push(note("Check folder access permissions. Anyone who can write here can add jobs, but cannot start them."));
            }
            Err(_) => messages.push(note(
                "Cannot open this folder. Restore it and check its permissions.",
            )),
        }
    }
    (messages, notes)
}

pub(crate) mod io;

pub(crate) mod pending;

/// Read-only inspection of the bounded inbox ledger; unknown fields stay compatible.
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Saved {
        records: Vec<SavedRecord>,
    }
    #[derive(Deserialize)]
    struct SavedRecord {
        name: String,
        hash: String,
        stamp: io::Stamp,
        job: Option<String>,
        queued: bool,
        reason: Option<String>,
    }
    bytes.len() <= 2 << 20
        && serde_json::from_slice::<Saved>(bytes).is_ok_and(|ledger| {
            ledger.records.len() <= MAX_RECORDS
                && ledger.records.iter().all(|r| {
                    let _ = (&r.stamp, r.queued);
                    io::allowed(&r.name)
                        && (r.hash.is_empty() || r.hash.len() == 64)
                        && r.job
                            .as_ref()
                            .is_none_or(|id| crate::validate_job_id(id).is_ok())
                        && r.reason.as_ref().is_none_or(|reason| reason.len() <= 1024)
                })
        })
}
