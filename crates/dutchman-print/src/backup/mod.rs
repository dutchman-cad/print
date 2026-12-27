//! Portable, bounded backups. This module never opens a printer or a state lock.
mod config;
mod container;
mod destination;
mod references;
mod restore;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

// Limits apply before allocation, including to files that are not recognized state.
// Fixed read ceilings are independent of values supplied by a backup's index.
const MAX_FILE: u64 = 64 << 30;
const MAX_TOTAL: u64 = 1 << 40;
const MAX_JSON: u64 = 16 << 20;
const MAX_HISTORY: u64 = 3073 * 10_000;

#[derive(Clone, Copy)]
struct Limits {
    file: u64,
    total: u64,
}
impl Limits {
    fn storage(storage: &crate::StorageConfig) -> Self {
        Self {
            file: storage.max_upload.min(MAX_FILE),
            total: storage.max_data.min(MAX_TOTAL),
        }
    }
}
fn limit_error(name: &str, limit: &str, bytes: u64) -> String {
    format!(
        "Cannot back up {}: {limit} limit is {bytes} bytes. Move files you no longer need out of the data folder, then try again.",
        crate::terminal_line(name)
    )
}
const MAX_INDEX: u64 = 16 << 20;
// Print keeps up to 5,000 jobs, each with a folder and several files.
const MAX_FILES: usize = 32_768;
const MAGIC: &[u8; 8] = b"DPRINT1\n";
const CONFIG: &str = "backup-config.toml";
const CHANGED: &str = "The data folder changed during backup. Stop the service and other Print commands, then try again.";
const INCOMPLETE: &str = "The saved records refer to missing jobs or print files. Stop the service, check the data folder, then make a new backup.";
const INVALID: &str =
    "The backup is damaged, unsupported, or exceeds its limits. Use another backup.";
const IO: &str =
    "Cannot read or write the backup. Check permissions and available space, then try again.";
type Result<T> = std::result::Result<T, String>;

#[derive(clap::Args)]
pub struct Flags {
    #[command(subcommand)]
    command: Command,
}
#[derive(clap::Subcommand)]
enum Command {
    /// Save the private data folder without contacting printers.
    Create {
        file: PathBuf,
        /// Include configuration with credentials removed.
        #[arg(long)]
        with_config: bool,
    },
    /// Verify every byte and list the contents without writing files.
    Check {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Restore into a new or empty --data-dir. Never sends printer commands.
    Restore { file: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub hash: String,
    /// Known state, staged job material, configuration, or an unrecognized file.
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Index {
    pub format_version: u32,
    pub print_version: String,
    pub created_at: String,
    pub source_data_dir: PathBuf,
    /// The same folder as Print was given it, when that is written differently: through a
    /// link, or on Windows. Saved job paths use this form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_data_dir_given: Option<PathBuf>,
    pub files: Vec<Entry>,
    pub reenter: Vec<String>,
}
impl Index {
    /// Every way the saved files may write the original data folder.
    fn sources(&self) -> Result<Vec<String>> {
        std::iter::once(&self.source_data_dir)
            .chain(&self.source_data_dir_given)
            .map(|path| {
                let path = path.to_str().ok_or(INVALID)?.replace('\\', "/");
                Ok(path.trim_end_matches('/').to_owned())
            })
            // An empty one would match every absolute path.
            .filter(|path| !path.as_ref().is_ok_and(String::is_empty))
            .collect()
    }
}
#[derive(Default, Serialize)]
pub struct Contents {
    pub jobs: usize,
    pub queue_entries: usize,
    pub history_records: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_to: Option<String>,
}
#[derive(Serialize)]
pub struct Report {
    #[serde(flatten)]
    pub index: Index,
    #[serde(flatten)]
    pub contents: Contents,
}

pub fn run(flags: &Flags, data: &Path, config: &Path, explicit_data: bool) -> Result<()> {
    let report = match &flags.command {
        Command::Create { file, with_config } => {
            create_selected(data, file, Some(config), *with_config)?
        }
        Command::Check { file, .. } => check(file)?,
        Command::Restore { file } => {
            if !explicit_data {
                return Err(
                    "Choose a new or empty folder with --data-dir for backup restore.".into(),
                );
            }
            restore(file, data)?
        }
    };
    let text = if matches!(flags.command, Command::Check { json: true, .. }) {
        serde_json::to_string_pretty(&report).map_err(|_| IO)?
    } else {
        let mut text = format!(
            "Backup: {} files, {} jobs, {} queue entries, {} history records.\n",
            report.index.files.len(),
            report.contents.jobs,
            report.contents.queue_entries,
            report.contents.history_records
        );
        if let (Some(from), Some(to)) = (&report.contents.history_from, &report.contents.history_to)
        {
            text.push_str(&format!("History: {from} to {to}.\n"));
        }
        for file in &report.index.files {
            text.push_str(&format!(
                "{}: {} bytes ({})\n",
                crate::terminal_line(&file.name),
                file.size,
                file.kind
            ));
        }
        for field in &report.index.reenter {
            text.push_str(&format!("Enter again: {}\n", crate::terminal_line(field)));
        }
        if matches!(flags.command, Command::Restore { .. }) {
            text.push_str("Jobs printed after this backup was made are listed as waiting again, so check the queue before starting anything; nothing starts by itself.\n");
        }
        text
    };
    writeln!(std::io::stdout().lock(), "{text}").map_err(|_| IO.to_owned())
}

fn read_capped(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| IO)?;
    if !meta.is_file() {
        return Err("A backup input is a link, special file, or exceeds its size limit. Stop Print and use a manual backup.".into());
    }
    if meta.len() > limit {
        return Err(format!("Cannot back up {}: the config size limit is {limit} bytes. Check the config file, then try again.", crate::terminal_line(&path.file_name().unwrap_or_default().to_string_lossy())));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| IO)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() as u64 > limit {
        return Err(format!("Cannot back up {}: the config size limit is {limit} bytes. Check the config file, then try again.", crate::terminal_line(&path.file_name().unwrap_or_default().to_string_lossy())));
    }
    Ok(bytes)
}

// Transients are skipped before opening them, including locks held on Windows.
fn transient(name: &str) -> bool {
    name.ends_with(".lock") || name.ends_with(".new")
}

// Exact names and prefix/suffix patterns share one table. A new state file needs one row.
const STATE_NAMES: &[(&str, &str)] = &[
    ("jobs.json", ""),
    ("saved.json", ""),
    ("queue.json", ""),
    ("safety.json", ""),
    ("confirmations.json", ""),
    ("history.jsonl", ""),
    ("history-pending.json", ""),
    ("history-pending.damaged.json", ""),
    ("notify.json", ""),
    ("results.jsonl", ""),
    ("result-context.jsonl", ""),
    ("care.json", ""),
    ("statistics.json", ""),
    ("statistics-recovery.json", ""),
    ("spools.json", ""),
    ("mqtt-discovery.json", ""),
    ("cost-", ".json"),
    ("messages-", ".json"),
    ("messages-", ".json.rate"),
    ("messages-", ".json.result"),
    ("inbox-", ".json"),
    ("simulation-", ".json"),
    ("stop-", ".json"),
];
fn kind(name: &str) -> &'static str {
    if name.contains('/') {
        if name.starts_with("projects/") || name == "kept-files/index.json" {
            return "state";
        }
        if name
            .split('/')
            .next()
            .is_some_and(|s| crate::validate_job_id(s).is_ok())
        {
            "job files"
        } else {
            "unrecognized"
        }
    } else if STATE_NAMES.iter().any(|(prefix, suffix)| {
        if suffix.is_empty() {
            name == *prefix
        } else {
            name.starts_with(prefix) && name.ends_with(suffix)
        }
    }) {
        "state"
    } else {
        "unrecognized"
    }
}

#[derive(PartialEq)]
struct Stamp {
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
fn walk(
    root: &Path,
    excluded: Option<&str>,
    limits: Limits,
) -> Result<std::collections::BTreeMap<String, Stamp>> {
    let mut result = std::collections::BTreeMap::new();
    let mut pending = vec![(root.to_owned(), String::new(), 0)];
    let mut seen = 0usize;
    let mut total = 0u64;
    while let Some((dir, prefix, depth)) = pending.pop() {
        if depth > 16 {
            return Err("Cannot back up a folder deeper than 16 levels. Move it out of the data folder, then try again.".into());
        }
        for item in std::fs::read_dir(&dir).map_err(|_| IO)? {
            let item = item.map_err(|_| IO)?;
            let leaf = item.file_name().into_string().map_err(|_| {
                "Cannot back up a file whose name is not UTF-8. Rename it, then try again."
            })?;
            let name = format!("{prefix}{leaf}");
            seen += 1;
            if seen > MAX_FILES {
                return Err(format!("Cannot back up {}: the file and folder count exceeds 32768. Move files out of the data folder, then try again.", crate::terminal_line(&name)));
            }
            if (prefix.is_empty() && transient(&leaf)) || excluded == Some(name.as_str()) {
                continue;
            }
            container::name(&name).map_err(|_| format!("Cannot back up {}: the name or path exceeds the portable path limits. Rename it or move it out of the data folder, then try again.", crate::terminal_line(&name)))?;
            let meta = item.path().symlink_metadata().map_err(|_| IO)?;
            if meta.is_dir() {
                pending.push((item.path(), format!("{name}/"), depth + 1));
            } else if meta.is_file() {
                total = total
                    .checked_add(meta.len())
                    .ok_or_else(|| limit_error(&name, "total payload", limits.total))?;
                if meta.len() > limits.file {
                    return Err(limit_error(&name, "per-file", limits.file));
                }
                if total > limits.total {
                    return Err(limit_error(&name, "total payload", limits.total));
                }
                if let Some(cap) = container::interpreted_limit(&name) {
                    if meta.len() > cap {
                        return Err(format!("Cannot back up {}: the interpreted state limit is {cap} bytes. Stop Print and check this state file, then try again.", crate::terminal_line(&name)));
                    }
                }
                #[cfg(unix)]
                use std::os::unix::fs::MetadataExt as _;
                result.insert(
                    name,
                    Stamp {
                        size: meta.len(),
                        modified: meta.modified().map_err(|_| IO)?,
                        #[cfg(unix)]
                        identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
                    },
                );
            } else {
                return Err("The data folder contains a link or special file. Stop Print and use a manual backup.".into());
            }
        }
    }
    Ok(result)
}

pub fn create(data: &Path, target: &Path, config: Option<&Path>) -> Result<Report> {
    create_with_storage(data, target, config, &crate::StorageConfig::default())
}
/// Create a backup using the service's upload and data limits, within read ceilings.
pub fn create_with_storage(
    data: &Path,
    target: &Path,
    config: Option<&Path>,
    storage: &crate::StorageConfig,
) -> Result<Report> {
    create_limited(
        data,
        target,
        config,
        config.is_some(),
        Limits::storage(storage),
    )
}
fn create_selected(
    data: &Path,
    target: &Path,
    config: Option<&Path>,
    with_config: bool,
) -> Result<Report> {
    create_limited(
        data,
        target,
        config,
        with_config,
        Limits::storage(&crate::StorageConfig::default()),
    )
}
fn create_limited(
    data: &Path,
    target: &Path,
    config: Option<&Path>,
    with_config: bool,
    limits: Limits,
) -> Result<Report> {
    let root = std::fs::canonicalize(data).map_err(|_| IO)?;
    let given = (data != root).then_some(data);
    let excluded = config
        .and_then(|path| std::fs::canonicalize(path).ok())
        .and_then(|path| path.strip_prefix(&root).ok().map(Path::to_owned))
        .and_then(|path| path.to_str().map(|s| s.replace('\\', "/")));
    let parent = std::fs::canonicalize(
        target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
    .map_err(|_| IO)?;
    // Otherwise our own temporary backup would change the snapshot being checked.
    if parent.starts_with(&root) {
        return Err("Save the backup outside the data folder.".into());
    }
    if target.symlink_metadata().is_ok() {
        return Err("The backup file already exists. Choose a new file name.".into());
    }
    let (configuration, reenter) = match config.filter(|_| with_config) {
        Some(path) => {
            let (bytes, fields) = config::redact(path)?;
            (Some(bytes), fields)
        }
        None => (None, Vec::new()),
    };
    let mut refusal = CHANGED.to_owned();
    for _ in 0..3 {
        match create_once(
            &root,
            given,
            target,
            configuration.as_deref(),
            &reenter,
            excluded.as_deref(),
            limits,
        ) {
            Err(error) if error == CHANGED || error == INCOMPLETE => refusal = error,
            result => return result,
        }
    }
    Err(refusal)
}
#[allow(clippy::too_many_arguments)]
fn create_once(
    root: &Path,
    given: Option<&Path>,
    target: &Path,
    configuration: Option<&[u8]>,
    reenter: &[String],
    excluded: Option<&str>,
    limits: Limits,
) -> Result<Report> {
    let before = snapshot(root, excluded, limits)?;
    if configuration.is_some() && before.contains_key(CONFIG) {
        return Err(
            "Move backup-config.toml out of the data folder before using --with-config.".into(),
        );
    }
    let mut index = Index {
        format_version: 1,
        print_version: env!("CARGO_PKG_VERSION").into(),
        created_at: crate::history::now(),
        source_data_dir: root.into(),
        source_data_dir_given: given.map(Path::to_owned),
        files: Vec::new(),
        reenter: reenter.to_vec(),
    };
    for (name, stamp) in &before {
        let mut source = container::source(&root.join(name))?;
        let (size, hash) = crate::safety::hash_stream(
            (&mut source).take(stamp.size.saturating_add(1)),
            std::io::sink(),
        )
        .map_err(|_| CHANGED)?;
        if size != stamp.size {
            return Err(CHANGED.into());
        }
        index.files.push(Entry {
            name: name.clone(),
            size,
            hash,
            kind: kind(name).into(),
        });
    }
    if let Some(bytes) = configuration {
        index.files.push(Entry {
            name: CONFIG.into(),
            size: bytes.len() as u64,
            hash: crate::safety::hash(bytes),
            kind: "configuration".into(),
        });
    }
    if before != snapshot(root, excluded, limits)? {
        return Err(CHANGED.into());
    }
    let mut total = 0u64;
    for entry in &index.files {
        if entry.size > limits.file {
            return Err(limit_error(&entry.name, "per-file", limits.file));
        }
        total = total
            .checked_add(entry.size)
            .ok_or_else(|| limit_error(&entry.name, "total payload", limits.total))?;
        if total > limits.total {
            return Err(limit_error(&entry.name, "total payload", limits.total));
        }
    }
    container::validate_index(&index).map_err(|_| "Cannot back up the file index: its names, file count, or metadata exceed the portable backup limits. Move files out of the data folder, then try again.")?;
    if serde_json::to_vec(&index).map_err(|_| IO)?.len() as u64 > MAX_INDEX {
        return Err("Cannot back up the file index: the index limit is 16777216 bytes. Move files out of the data folder, then try again.".into());
    }
    let mut scratch = restore::Scratch::file(target)?;
    let mut file = scratch.open()?;
    container::header(&mut file, &index)?;
    let mut contents = Contents::default();
    let mut references = references::References::default();
    for entry in &index.files {
        let bytes = if entry.kind == "configuration" {
            container::copy(entry, &mut configuration.ok_or(INVALID)?, &mut file)?
        } else {
            let mut source = container::source(&root.join(&entry.name))?;
            container::copy(entry, &mut source, &mut file).map_err(|error| {
                if error == INVALID {
                    CHANGED.into()
                } else {
                    error
                }
            })?
        };
        container::summarize(entry, &bytes, &mut contents)
            .and_then(|()| references.read(entry, &bytes))
            .map_err(|_| format!("Cannot back up {}: the saved state is invalid or exceeds its interpretation limits. Stop Print and check this state file, then try again.", crate::terminal_line(&entry.name)))?;
    }
    file.sync_all().map_err(|_| IO)?;
    drop(file);
    if before != snapshot(root, excluded, limits)? {
        return Err(CHANGED.into());
    }
    references.finish(&index)?;
    scratch.publish_file(target)?;
    Ok(Report { index, contents })
}

pub fn check(file: &Path) -> Result<Report> {
    let mut file = container::open(file)?;
    let index = container::index(&mut file)?;
    let contents = container::payloads(&mut file, &index, |entry, reader| {
        container::copy(entry, reader, &mut std::io::sink())
    })?;
    Ok(Report { index, contents })
}
pub fn restore(file: &Path, data: &Path) -> Result<Report> {
    restore::restore(file, data)
}

fn snapshot(
    root: &Path,
    excluded: Option<&str>,
    limits: Limits,
) -> Result<std::collections::BTreeMap<String, Stamp>> {
    walk(root, excluded, limits).map_err(|error| if error == IO { CHANGED.into() } else { error })
}
