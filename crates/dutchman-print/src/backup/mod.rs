//! Portable, bounded backups. This module never opens a printer or a state lock.
mod config;
mod container;
mod references;
mod restore;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

// Limits apply before allocation, including to files that are not recognized state.
const MAX_FILE: u64 = 64 << 20;
const MAX_TOTAL: u64 = 1 << 30;
const MAX_INDEX: u64 = 4 << 20;
const MAX_FILES: usize = 8192;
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
    pub files: Vec<Entry>,
    pub reenter: Vec<String>,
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
        text
    };
    writeln!(std::io::stdout().lock(), "{text}").map_err(|_| IO.to_owned())
}

fn read(path: &Path) -> Result<Vec<u8>> {
    read_capped(path, MAX_FILE)
}
fn read_capped(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| IO)?;
    if !meta.is_file() || meta.len() > limit {
        return Err("A backup input is a link, special file, or exceeds its size limit. Stop Print and use a manual backup.".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| IO)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() as u64 > limit {
        return Err(INVALID.into());
    }
    Ok(bytes)
}

// Skip only files the persistence code identifies as locks or replacement scratch.
fn transient(name: &str) -> bool {
    let cli = name.starts_with("simulation-");
    let stop = name.starts_with("stop-");
    name == "serve.lock"
        || name == "history.lock"
        || (cli && name.ends_with(".lock"))
        || (name.ends_with(".new")
            && (cli
                || stop
                || matches!(
                    name,
                    "jobs.new"
                        | "saved.new"
                        | "queue.new"
                        | "safety.new"
                        | "confirmations.new"
                        | "history.new"
                        | "history-pending.new"
                        | "history-pending.damaged.new"
                        | "notify.new"
                )))
}
fn kind(name: &str) -> &'static str {
    if name.contains('/') {
        if name
            .split('/')
            .next()
            .is_some_and(|s| crate::validate_job_id(s).is_ok())
        {
            "job files"
        } else {
            "unrecognized"
        }
    } else if matches!(
        name,
        "jobs.json"
            | "saved.json"
            | "queue.json"
            | "safety.json"
            | "confirmations.json"
            | "history.jsonl"
            | "history-pending.json"
            | "history-pending.damaged.json"
            | "notify.json"
    ) || ((name.starts_with("simulation-") || name.starts_with("stop-"))
        && name.ends_with(".json"))
    {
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
fn walk(root: &Path, excluded: Option<&str>) -> Result<std::collections::BTreeMap<String, Stamp>> {
    let mut result = std::collections::BTreeMap::new();
    let mut pending = vec![(root.to_owned(), String::new(), 0)];
    let mut seen = 0usize;
    let mut total = 0u64;
    while let Some((dir, prefix, depth)) = pending.pop() {
        if depth > 16 {
            return Err(INVALID.into());
        }
        for item in std::fs::read_dir(&dir).map_err(|_| IO)? {
            seen += 1;
            if seen > MAX_FILES {
                return Err(INVALID.into());
            }
            let item = item.map_err(|_| IO)?;
            let leaf = item.file_name().into_string().map_err(|_| INVALID)?;
            if prefix.is_empty() && transient(&leaf) {
                continue;
            }
            let name = format!("{prefix}{leaf}");
            if excluded == Some(name.as_str()) {
                continue;
            }
            container::name(&name)?;
            let meta = item.path().symlink_metadata().map_err(|_| IO)?;
            if meta.is_dir() {
                pending.push((item.path(), format!("{name}/"), depth + 1));
            } else if meta.is_file() {
                total = total.checked_add(meta.len()).ok_or(INVALID)?;
                if meta.len() > MAX_FILE || total > MAX_TOTAL {
                    return Err(INVALID.into());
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
    create_selected(data, target, config, config.is_some())
}
fn create_selected(
    data: &Path,
    target: &Path,
    config: Option<&Path>,
    with_config: bool,
) -> Result<Report> {
    let root = std::fs::canonicalize(data).map_err(|_| IO)?;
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
            target,
            configuration.as_deref(),
            &reenter,
            excluded.as_deref(),
        ) {
            Err(error) if error == CHANGED || error == INCOMPLETE => refusal = error,
            result => return result,
        }
    }
    Err(refusal)
}
fn create_once(
    root: &Path,
    target: &Path,
    configuration: Option<&[u8]>,
    reenter: &[String],
    excluded: Option<&str>,
) -> Result<Report> {
    let before = snapshot(root, excluded)?;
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
        files: Vec::new(),
        reenter: reenter.to_vec(),
    };
    for name in before.keys() {
        let bytes = read(&root.join(name)).map_err(|_| CHANGED)?;
        index.files.push(Entry {
            name: name.clone(),
            size: bytes.len() as u64,
            hash: crate::safety::hash(&bytes),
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
    if before != snapshot(root, excluded)? {
        return Err(CHANGED.into());
    }
    container::validate_index(&index)?;
    let mut scratch = restore::Scratch::file(target)?;
    let mut file = scratch.open()?;
    container::header(&mut file, &index)?;
    let mut contents = Contents::default();
    let mut references = references::References::default();
    for entry in &index.files {
        let bytes = if entry.kind == "configuration" {
            configuration.ok_or(INVALID)?.to_vec()
        } else {
            read(&root.join(&entry.name)).map_err(|_| CHANGED)?
        };
        container::verify(entry, &bytes).map_err(|_| CHANGED)?;
        container::summarize(entry, &bytes, &mut contents)?;
        references.read(entry, &bytes)?;
        file.write_all(&bytes).map_err(|_| IO)?;
    }
    file.sync_all().map_err(|_| IO)?;
    drop(file);
    if before != snapshot(root, excluded)? {
        return Err(CHANGED.into());
    }
    references.finish(&index)?;
    scratch.publish_file(target)?;
    Ok(Report { index, contents })
}

pub fn check(file: &Path) -> Result<Report> {
    let mut file = container::open(file)?;
    let index = container::index(&mut file)?;
    let contents = container::payloads(&mut file, &index, |_, _| Ok(()))?;
    Ok(Report { index, contents })
}
pub fn restore(file: &Path, data: &Path) -> Result<Report> {
    restore::restore(file, data)
}

fn snapshot(
    root: &Path,
    excluded: Option<&str>,
) -> Result<std::collections::BTreeMap<String, Stamp>> {
    walk(root, excluded).map_err(|error| if error == IO { CHANGED.into() } else { error })
}
