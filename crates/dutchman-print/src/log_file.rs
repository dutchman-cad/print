//! `serve --log-file`: a private, bounded copy of what the service writes to its window.
//!
//! The file can never hold anything up. Callers only add a line to a bounded queue; one
//! thread does every file operation. A line that does not fit or cannot be written is dropped
//! and counted, and the count is written once the file works again.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::config::Config;

/// Size at which the file becomes `PATH.1` and a new one is started.
const LIMIT: u64 = 5 * 1000 * 1000;
/// Lines waiting for a slow drive. With `LINE`, also the largest single write, below `LIMIT`.
const QUEUE: usize = 1024;
const LINE: usize = 4096;
/// How long a failing file is left alone when no new line arrives.
const RETRY: Duration = Duration::from_secs(5);
/// How long starting waits for a drive that does not answer.
const START: Duration = Duration::from_secs(3);
/// How long the end of the program waits for lines still in the queue.
const FINISH: Duration = Duration::from_millis(250);

static ACTIVE: OnceLock<LogFile> = OnceLock::new();

/// Where lines go. Only the writer thread uses it, so every call may block.
trait Target: Send + 'static {
    /// Why this path must not be used at all.
    fn check(&self) -> Result<(), String>;
    fn append(&mut self, bytes: &[u8]) -> std::io::Result<()>;
}

#[derive(Default)]
struct Counts {
    /// Lines that found the queue full.
    dropped: AtomicU64,
    /// Lines in the queue or being written.
    pending: AtomicUsize,
}

struct LogFile {
    lines: SyncSender<String>,
    counts: Arc<Counts>,
    secrets: Vec<String>,
    /// Whether the config was readable, so its secrets are known.
    config_read: bool,
}

/// The first answer from the writer: refused, or the reason it cannot write yet.
type Opened = Result<Option<std::io::Error>, String>;

impl LogFile {
    fn open(
        target: impl Target,
        secrets: Vec<String>,
        config_read: bool,
    ) -> std::io::Result<(Self, Receiver<Opened>)> {
        let (lines, queue) = sync_channel(QUEUE);
        let (opened, answer) = sync_channel(1);
        let counts = Arc::new(Counts::default());
        let shared = counts.clone();
        std::thread::Builder::new()
            .name("log-file".into())
            .spawn(move || writer(target, &queue, &shared, &opened))?;
        let log = Self {
            lines,
            counts,
            secrets,
            config_read,
        };
        Ok((log, answer))
    }

    /// Never waits: the line is queued, or dropped and counted.
    fn record(&self, text: &str) {
        let text = crate::config::redact(text.to_owned(), &self.secrets, 4);
        let mut line = crate::terminal_line(&text);
        let mut end = LINE.min(line.len());
        while !line.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        line.truncate(end);
        self.counts.pending.fetch_add(1, Ordering::SeqCst);
        if self.lines.try_send(stamped(&line)).is_err() {
            self.counts.pending.fetch_sub(1, Ordering::SeqCst);
            self.counts.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn drain(&self, limit: Duration) {
        let began = Instant::now();
        while self.counts.pending.load(Ordering::SeqCst) > 0 && began.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn stamped(line: &str) -> String {
    let now = time::OffsetDateTime::now_utc();
    let time = now
        .replace_nanosecond(0)
        .unwrap_or(now)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    format!("{time} {line}\n")
}

fn missed(count: u64) -> String {
    match count {
        0 => String::new(),
        1 => stamped("1 message was not saved."),
        _ => stamped(&format!("{count} messages were not saved.")),
    }
}

fn writer(
    mut target: impl Target,
    queue: &Receiver<String>,
    counts: &Counts,
    opened: &SyncSender<Opened>,
) {
    if let Err(message) = target.check() {
        // After a slow start nobody waits for this answer any more.
        if let Err(unheard) = opened.send(Err(message)) {
            if let Err(message) = unheard.0 {
                window(&format!("dutchman-print: {message}"));
            }
        }
        return;
    }
    let first = target.append(&[]).err();
    let mut working = first.is_none();
    let _ = opened.send(Ok(first));
    let mut failed = 0_u64;
    loop {
        let waiting = failed > 0 || counts.dropped.load(Ordering::SeqCst) > 0;
        let next = if waiting {
            match queue.recv_timeout(RETRY) {
                Ok(line) => Some(line),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match queue.recv() {
                Ok(line) => Some(line),
                Err(_) => return,
            }
        };
        // Lines are dropped only while the queue is full, so their count comes after it.
        let lines: Vec<String> = next
            .into_iter()
            .chain(queue.try_iter().take(QUEUE.saturating_sub(1)))
            .collect();
        let dropped = counts.dropped.swap(0, Ordering::SeqCst);
        let text = format!("{}{}{}", missed(failed), lines.concat(), missed(dropped));
        match target.append(text.as_bytes()) {
            Ok(()) => {
                failed = 0;
                working = true;
            }
            Err(err) => {
                let count = u64::try_from(lines.len()).unwrap_or(u64::MAX);
                failed = failed.saturating_add(count).saturating_add(dropped);
                if working {
                    window(&format!("dutchman-print: {}", unwritable(&err)));
                }
                working = false;
            }
        }
        counts.pending.fetch_sub(lines.len(), Ordering::SeqCst);
    }
}

fn unwritable(err: &std::io::Error) -> String {
    format!("Cannot write the log file: {err}. Print keeps running and will try again. Check the file's folder, its permissions, and free space.")
}

struct FileTarget {
    path: PathBuf,
    data: PathBuf,
    config: PathBuf,
    limit: u64,
}

impl Target for FileTarget {
    fn check(&self) -> Result<(), String> {
        check(&self.path, &self.data, &self.config)
    }

    // Opened for each write: a removed or replaced file is noticed, and Windows can rename it.
    fn append(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut file = open(&self.path)?;
        let mut size = file.metadata()?.len();
        let added = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > 0 && size.saturating_add(added) > self.limit {
            drop(file);
            std::fs::rename(&self.path, older(&self.path))?;
            file = open(&self.path)?;
            size = file.metadata()?.len();
        }
        if bytes.is_empty() {
            return Ok(());
        }
        // A power cut can leave half a line at the end.
        let mut last = *b"\n";
        if size > 0 {
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        file.seek(SeekFrom::End(0))?;
        let written = if last == *b"\n" {
            file.write_all(bytes)
        } else {
            file.write_all(&[b"\n", bytes].concat())
        };
        if written.is_err() {
            // These lines are counted as not saved, so do not keep some of them.
            let _ = file.set_len(size);
        }
        written
    }
}

/// Opens the file for this user only, and never through a link or a waiting pipe.
fn open(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("it is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

fn older(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    name.into()
}

/// The path with links in its existing folders resolved; the rest may not exist yet.
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(found) = at.canonicalize() {
            return Some(rest.iter().rev().fold(found, |path, name| path.join(name)));
        }
        // None for a name such as `..`, whose meaning depends on the missing folder.
        rest.push(at.file_name()?);
        at = at.parent()?;
    }
}

/// Refuses a log file that is a folder or a link, or that Print needs for something else.
pub(crate) fn check(path: &Path, data: &Path, config: &Path) -> Result<(), String> {
    let unusable = |why: &str| {
        Err(format!(
            "Cannot use {} as the log file: {why}",
            crate::terminal_line(&path.display().to_string())
        ))
    };
    let is_folder = "it is a folder. Add a file name, such as print.log.";
    if path.as_os_str().is_empty() {
        return Err(
            "The log file has no name. Give --log-file a file name, such as print.log.".into(),
        );
    }
    let ends_in_separator = path
        .to_string_lossy()
        .chars()
        .next_back()
        .is_some_and(std::path::is_separator);
    let Ok(path) = std::path::absolute(path) else {
        return unusable("its full path cannot be found. Give the full path.");
    };
    let (Some(name), Some(folder)) = (path.file_name(), path.parent()) else {
        return unusable(is_folder);
    };
    if ends_in_separator {
        return unusable(is_folder);
    }
    let Some(folder) = resolved(folder) else {
        return unusable("its folder cannot be found. Give the full path without \"..\".");
    };
    let target = folder.join(name);
    for (file, older) in [(target.clone(), false), (older(&target), true)] {
        if let Ok(found) = file.symlink_metadata() {
            let kind = found.file_type();
            if older && (kind.is_symlink() || !kind.is_file()) {
                return unusable("the same name with .1 added, for the older messages, is not a regular file. Choose another name.");
            }
            if kind.is_symlink() {
                return unusable("it is a link. Give the path of the file itself.");
            }
            if kind.is_dir() {
                return unusable(is_folder);
            }
            if !kind.is_file() {
                return unusable("it is not a regular file. Choose another path.");
            }
        }
        // Compare the real path too: a file system can ignore upper and lower case.
        let real = file.canonicalize().unwrap_or(file);
        if resolved(config).is_some_and(|config| config == real) {
            return unusable("Print's config is there. Choose another path.");
        }
    }
    // Every file Print keeps in the data folder has another ending, and its subfolders hold
    // jobs that are deleted when they expire.
    let named_log = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("log"))
        // A colon would name a hidden stream of another file on Windows.
        && !(cfg!(windows) && name.to_string_lossy().contains(':'));
    if let Some(data) = std::path::absolute(data)
        .ok()
        .and_then(|data| resolved(&data))
    {
        if folder.starts_with(&data) && (folder != data || !named_log) {
            return unusable("Print keeps its own files there. In the data folder, use a name that ends in .log, not in a subfolder; or choose another folder.");
        }
    }
    Ok(())
}

/// Every configured value that must not reach the file, longest first.
fn secrets(config: Option<&Config>, password: Option<String>) -> Vec<String> {
    let mut values = config.map(Config::private_values).unwrap_or_default();
    // This computer's own address is no secret, and the service's first message names it.
    values.retain(|value| {
        value != "localhost"
            && !value
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    });
    values.extend(password.filter(|value| !value.is_empty()));
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    values
}

/// Starts copying messages to `path`. Refuses a path that must not be used; a file that only
/// cannot be written now is reported, and the service runs without it. Pass no config when it
/// could not be read: then only [`failed`] knows what is safe to write.
pub fn start(
    path: &Path,
    data: &Path,
    config_path: &Path,
    config: Option<&Config>,
) -> Result<(), String> {
    // The absolute form of an empty path is an error, not a file name.
    if path.as_os_str().is_empty() {
        return check(path, data, config_path);
    }
    let target = FileTarget {
        path: std::path::absolute(path).unwrap_or_else(|_| path.to_owned()),
        data: data.to_owned(),
        config: config_path.to_owned(),
        limit: LIMIT,
    };
    let password = std::env::var("DUTCHMAN_PRINT_PASSWORD").ok();
    let (log, opened) = match LogFile::open(target, secrets(config, password), config.is_some()) {
        Ok(started) => started,
        Err(err) => {
            say(&format!("dutchman-print: {}", unwritable(&err)));
            return Ok(());
        }
    };
    let problem = match opened.recv_timeout(START) {
        Ok(Err(refused)) => return Err(refused),
        Ok(Ok(problem)) => problem.map(|err| unwritable(&err)),
        Err(_) => Some("The log file's drive does not answer. Print keeps running and will try again. Check the drive.".into()),
    };
    if ACTIVE.set(log).is_ok() {
        // An internal error also goes to the window; keep it for a bug report.
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record(&info.to_string());
            before(info);
        }));
    }
    if let Some(problem) = problem {
        say(&format!("dutchman-print: {problem}"));
    }
    Ok(())
}

/// Adds one message to the log file, if there is one. Never waits.
pub fn record(message: &str) {
    if let Some(log) = ACTIVE.get() {
        log.record(message);
    }
}

/// Writes one message to the log file and the window. The file comes first, because a window
/// can be paused by the person using it.
pub fn say(message: &str) {
    record(message);
    window(message);
}

/// Adds the error that ends the program. Without a readable config its private values are not
/// known, so the file then only says where to look.
pub fn failed(message: &str) {
    if let Some(log) = ACTIVE.get() {
        log.record(if log.config_read {
            message
        } else {
            "dutchman-print: the config could not be used. Run dutchman-print config-check to see why."
        });
    }
}

/// Gives the last messages a moment to reach the file. A file that does not answer is left.
pub fn finish() {
    if let Some(log) = ACTIVE.get() {
        log.drain(FINISH);
    }
}

// A failed write is ignored, so a closed window or pipe cannot stop anything.
fn window(message: &str) {
    let _ = std::io::stderr().write_all(format!("{message}\n").as_bytes());
}

#[cfg(test)]
#[path = "log_file_tests.rs"]
mod tests;
