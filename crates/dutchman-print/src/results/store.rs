use super::*;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::sync::{Arc, OnceLock};

pub(super) const MAX_BYTES: u64 = 32 << 20;
pub(super) const MAX_LINE: u64 = 4096;
pub(super) const MAX_ANSWERS: usize = 10_000;
pub(super) const MAX_HISTORY: usize = 50_000;
const WARNING: &str = "The results file is damaged. Earlier readable answers are shown. Back up results.jsonl and restore a valid file before saving another result.";
const TORN_WARNING: &str = "The last results line is incomplete. Earlier readable answers are shown. Saving another result will preserve the incomplete line in results.jsonl.damaged and continue.";
const LIMIT_WARNING: &str = "The results file is at its retention limit. Earlier readable answers are shown. Saving another result will first remove older corrections, then answers for prints no longer in history, if needed.";
pub(super) fn error(_: impl std::fmt::Display) -> Error {
    Error::Failed("Cannot save or read print results. Check results.jsonl, permissions and available space in the private data folder. Printer actions are unaffected.".into())
}
// Bound disk/CPU workers independently of every machine and history-write lock.
type Readers =
    std::sync::Mutex<BTreeMap<(std::path::PathBuf, bool), std::sync::Weak<tokio::sync::Semaphore>>>;
async fn permit(root: &Path, disk: bool) -> Result<tokio::sync::OwnedSemaphorePermit, Error> {
    static READERS: OnceLock<Readers> = OnceLock::new();
    let semaphore = {
        let mut readers = READERS
            .get_or_init(Readers::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        readers.retain(|_, semaphore| semaphore.strong_count() > 0);
        let key = (
            std::path::absolute(root).unwrap_or_else(|_| root.to_owned()),
            disk,
        );
        if let Some(semaphore) = readers.get(&key).and_then(std::sync::Weak::upgrade) {
            semaphore
        } else {
            let semaphore = Arc::new(tokio::sync::Semaphore::new(2));
            readers.insert(key, Arc::downgrade(&semaphore));
            semaphore
        }
    };
    tokio::time::timeout(
        std::time::Duration::from_millis(200),
        semaphore.acquire_owned(),
    )
    .await
    .map_err(|_| busy())?
    .map_err(|_| busy())
}
fn busy() -> Error {
    Error::Refused("Results are busy. Try again shortly; printer actions are unaffected.".into())
}
pub(super) async fn query_permit(root: &Path) -> Result<tokio::sync::OwnedSemaphorePermit, Error> {
    permit(root, false).await
}
pub(super) async fn worker<T: Send + 'static>(
    root: &Path,
    f: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let permit = permit(root, true).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f()
    })
    .await
    .map_err(error)?
}
fn regular(path: &Path) -> Result<(), Error> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(error("not a regular file"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(error("not private"));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(error(e)),
    }
}
/// Streaming, byte-, line- and count-capped scan. No history write lock, ever.
pub(super) struct Journal<T> {
    pub records: Vec<T>,
    pub damaged: bool,
    pub tail: Vec<u8>,
    pub valid_bytes: u64,
}
impl<T> Journal<T> {
    fn empty() -> Self {
        Self {
            records: Vec::new(),
            damaged: false,
            tail: Vec::new(),
            valid_bytes: 0,
        }
    }
}
/// Unterminated tails are distinct from corrupt complete lines. Only writers repair them.
pub(super) fn scan<T: serde::de::DeserializeOwned>(
    path: &Path,
    bytes: u64,
    line_limit: u64,
    count: usize,
) -> Result<Journal<T>, Error> {
    if path.file_name().is_some_and(|name| name != "history.jsonl") {
        regular(path)?;
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Journal::empty()),
        Err(e) => return Err(error(e)),
    };
    if file.metadata().map_err(error)?.len() > bytes {
        return Err(error("size limit"));
    }
    let mut reader = BufReader::new(file.take(bytes + 1));
    let mut journal = Journal::empty();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut reader)
            .take(line_limit + 1)
            .read_until(b'\n', &mut line)
            .map_err(error)?;
        if n == 0 {
            return Ok(journal);
        }
        let end = journal.valid_bytes.saturating_add(n as u64);
        if n as u64 > line_limit || end > bytes {
            journal.damaged = true;
            return Ok(journal);
        }
        if line.last() != Some(&b'\n') {
            journal.tail = line;
            return Ok(journal);
        }
        if journal.records.len() >= count {
            journal.damaged = true;
            return Ok(journal);
        }
        match serde_json::from_slice(&line) {
            Ok(record) => journal.records.push(record),
            Err(_) => {
                journal.damaged = true;
                return Ok(journal);
            }
        }
        journal.valid_bytes = end;
    }
}
pub(super) fn answer_valid(answer: &Answer) -> bool {
    let j = Judgment {
        verdict: answer.judgment.verdict,
        count: answer.judgment.count,
        reason: answer.judgment.reason,
        note: answer.judgment.note.clone(),
    };
    j.validate(answer.pieces).is_ok()
        && answer.printer.len() <= 256
        && answer.job_id.len() <= 256
        && crate::history::parse_time(&answer.started_at).is_ok()
        && crate::history::parse_time(&answer.recorded_at).is_ok()
        && answer
            .filament_preset
            .as_ref()
            .is_none_or(|p| p.len() <= 256 && !p.chars().any(char::is_control))
        && answer.pieces.is_none_or(|p| p > 0 && p <= MAX_COUNT)
}
pub(super) fn read(root: &Path) -> Result<Results, Error> {
    let journal = scan::<Answer>(
        &root.join("results.jsonl"),
        MAX_BYTES,
        MAX_LINE,
        MAX_ANSWERS,
    )?;
    let mut results = Results::default();
    for answer in journal.records {
        if !answer_valid(&answer) {
            results.warning = Some(WARNING.into());
            return Ok(results);
        }
        results.add(answer);
    }
    results.warning = if journal.damaged {
        Some(WARNING.into())
    } else if !journal.tail.is_empty() {
        Some(TORN_WARNING.into())
    } else if results.answers.len() >= MAX_ANSWERS {
        Some(LIMIT_WARNING.into())
    } else {
        None
    };
    Ok(results)
}
pub(super) async fn load(root: &Path) -> Result<Results, Error> {
    let root = root.to_owned();
    let work_root = root.clone();
    worker(&root, move || read(&work_root)).await
}
pub(super) async fn history(root: &Path) -> Result<Vec<Record>, Error> {
    let path = root.join("history.jsonl");
    worker(root, move || Ok(history_snapshot(&path)?.records)).await
}
// A separate OS lock for results, never one used by machine actions or history.
// Nonblocking acquisition also prevents a stuck result writer accumulating workers.
pub(super) fn lock(root: &Path, name: &str) -> Result<std::fs::File, Error> {
    regular(&root.join(name))?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(0);
    }
    let file = options.open(root.join(name)).map_err(error)?;
    #[cfg(unix)]
    rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
        .map_err(error)?;
    #[cfg(not(any(unix, windows)))]
    return Err(error("Unsupported results locking"));
    Ok(file)
}
pub(super) fn append_line(root: &Path, name: &str, value: &impl Serialize) -> Result<(), Error> {
    let path = root.join(name);
    regular(&path)?;
    let mut bytes = serde_json::to_vec(value).map_err(error)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_LINE {
        return Err(error("line limit"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(error)?;
    if file
        .metadata()
        .map_err(error)?
        .len()
        .saturating_add(bytes.len() as u64)
        > MAX_BYTES
    {
        return Err(error("full"));
    }
    file.write_all(&bytes).map_err(error)?;
    file.sync_all().map_err(error)?;
    #[cfg(unix)]
    std::fs::File::open(root)
        .and_then(|f| f.sync_all())
        .map_err(error)?;
    Ok(())
}
pub(super) fn history_snapshot(path: &Path) -> Result<Journal<Record>, Error> {
    let journal = scan(path, 160 << 20, 3072, MAX_HISTORY)?;
    if journal.damaged || !journal.tail.is_empty() {
        return Err(Error::Failed("Cannot read complete print history. Restore history.jsonl before judging prints or requesting result totals.".into()));
    }
    Ok(journal)
}

/// Called only with the journal's own OS lock held. Preserve bytes before truncating.
pub(super) fn recover_tail<T>(root: &Path, name: &str, journal: &Journal<T>) -> Result<(), Error> {
    if journal.tail.is_empty() {
        return Ok(());
    }
    let damaged = root.join(format!("{name}.damaged"));
    regular(&damaged)?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut backup = options.open(&damaged).map_err(error)?;
    if backup
        .metadata()
        .map_err(error)?
        .len()
        .saturating_add(journal.tail.len() as u64)
        > MAX_BYTES
    {
        return Err(Error::Failed(format!("The {name}.damaged backup is full. Archive it privately before saving again. Printer actions are unaffected.")));
    }
    backup.write_all(&journal.tail).map_err(error)?;
    backup.sync_all().map_err(error)?;
    sync_directory(root)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(root.join(name))
        .map_err(error)?;
    file.set_len(journal.valid_bytes).map_err(error)?;
    file.sync_all().map_err(error)
}
fn sync_directory(root: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    std::fs::File::open(root)
        .and_then(|f| f.sync_all())
        .map_err(error)?;
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}
pub(super) fn line(value: &impl Serialize) -> Result<String, Error> {
    let mut line = serde_json::to_string(value).map_err(error)?;
    line.push('\n');
    if line.len() as u64 > MAX_LINE {
        return Err(error("line limit"));
    }
    Ok(line)
}
/// Sync a private temporary copy and atomically replace, under the journal's own lock.
pub(super) fn rewrite(root: &Path, name: &str, text: &str) -> Result<(), Error> {
    if text.len() as u64 > MAX_BYTES {
        return Err(error("full"));
    }
    regular(&root.join(name))?;
    // create_new refuses a stale or hostile temporary path instead of following it.
    let temporary = root.join(format!(
        "{name}.{}.new",
        crate::new_job_id().map_err(error)?
    ));
    crate::private_write::Pending::create(&temporary, text)
        .and_then(|pending| pending.rename(&root.join(name)))
        .map_err(error)?;
    sync_directory(root)
}
const CAPACITY: &str = "The results file has no room for another answer without losing a print still in history. Back up results.jsonl and reduce retained history before trying again. Printer actions are unaffected.";

pub(super) async fn append(root: &Path, answer: Answer) -> Result<(), Error> {
    if !answer_valid(&answer) {
        return Err(error("invalid answer"));
    }
    let disk_permit = permit(root, true).await?;
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let _permit = disk_permit;
        let _lock = lock(&root, "results.lock")?;
        let mut journal = scan::<Answer>(
            &root.join("results.jsonl"),
            MAX_BYTES,
            MAX_LINE,
            MAX_ANSWERS,
        )?;
        if journal.damaged || journal.records.iter().any(|a| !answer_valid(a)) {
            return Err(error("damaged"));
        }
        let new_line = line(&answer)?;
        recover_tail(&root, "results.jsonl", &journal)?;
        if journal.records.len() < MAX_ANSWERS
            && journal.valid_bytes.saturating_add(new_line.len() as u64) <= MAX_BYTES
        {
            return append_line(&root, "results.jsonl", &answer);
        }
        journal.records.push(answer);
        let history = history_snapshot(&root.join("history.jsonl"))?;
        let retained: std::collections::BTreeSet<_> =
            history.records.iter().filter_map(key).collect();
        let mut newest = BTreeMap::new();
        let mut lines = Vec::new();
        let mut bytes = 0usize;
        for (i, a) in journal.records.iter().enumerate() {
            newest.insert(a.key(), i);
            let text = line(a)?;
            bytes = bytes.saturating_add(text.len());
            lines.push(Some(text));
        }
        let mut count = lines.len();
        // Old corrections go first, then the oldest answers absent from history.
        for corrections in [true, false] {
            for (i, a) in journal.records.iter().enumerate() {
                if count <= MAX_ANSWERS && bytes as u64 <= MAX_BYTES {
                    break;
                }
                let eligible = if corrections {
                    newest.get(&a.key()).is_some_and(|latest| *latest != i)
                } else {
                    !retained.contains(&a.key())
                };
                // The new answer must survive even if history changes during this save.
                if eligible && i + 1 < journal.records.len() {
                    if let Some(text) = lines.get_mut(i).and_then(Option::take) {
                        bytes = bytes.saturating_sub(text.len());
                        count = count.saturating_sub(1);
                    }
                }
            }
        }
        if count > MAX_ANSWERS || bytes as u64 > MAX_BYTES {
            return Err(Error::Failed(CAPACITY.into()));
        }
        rewrite(
            &root,
            "results.jsonl",
            &lines.into_iter().flatten().collect::<String>(),
        )
    })
    .await
    .map_err(error)?
}
pub(super) async fn contexts(root: &Path) -> Result<BTreeMap<String, context::Context>, Error> {
    let path = root.join("result-context.jsonl");
    worker(root, move || {
        let journal = scan::<context::Context>(&path, MAX_BYTES, MAX_LINE, MAX_HISTORY)?;
        if journal.damaged || !journal.tail.is_empty() {
            return Err(error("damaged result context"));
        }
        let mut by_job = BTreeMap::new();
        for context in journal.records {
            context.validate()?;
            by_job.insert(context.job_id.clone(), context);
        }
        Ok(by_job)
    })
    .await
}
