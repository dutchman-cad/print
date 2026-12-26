use super::*;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::sync::{Arc, OnceLock};

pub(super) const MAX_BYTES: u64 = 32 << 20;
pub(super) const MAX_LINE: u64 = 4096;
pub(super) const MAX_ANSWERS: usize = 10_000;
const MAX_HISTORY: usize = 50_000;
const WARNING: &str = "The results file is damaged or full. Earlier readable answers are shown. Back up results.jsonl and restore a valid file with available space before saving another result.";
pub(super) fn error(_: impl std::fmt::Display) -> Error {
    Error::Failed("Cannot save or read print results. Check results.jsonl, permissions and available space in the private data folder. Printer actions are unaffected.".into())
}
// Bound disk/CPU workers independently of every machine and history-write lock.
type Readers =
    std::sync::Mutex<BTreeMap<(std::path::PathBuf, bool), std::sync::Weak<tokio::sync::Semaphore>>>;
fn permit(root: &Path, disk: bool) -> Result<tokio::sync::OwnedSemaphorePermit, Error> {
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
    semaphore.try_acquire_owned().map_err(|_| {
        Error::Refused(
            "Results are busy. Try again shortly; printer actions are unaffected.".into(),
        )
    })
}
pub(super) fn query_permit(root: &Path) -> Result<tokio::sync::OwnedSemaphorePermit, Error> {
    permit(root, false)
}
async fn worker<T: Send + 'static>(
    root: &Path,
    f: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let permit = permit(root, true)?;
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
fn scan<T: serde::de::DeserializeOwned>(
    path: &Path,
    bytes: u64,
    line_limit: u64,
    count: usize,
) -> Result<(Vec<T>, bool), Error> {
    if path.file_name().is_some_and(|name| name != "history.jsonl") {
        regular(path)?;
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(e) => return Err(error(e)),
    };
    if file.metadata().map_err(error)?.len() > bytes {
        return Err(error("size limit"));
    }
    let mut reader = BufReader::new(file.take(bytes + 1));
    let mut records = Vec::new();
    let mut line = Vec::new();
    let mut total = 0u64;
    loop {
        line.clear();
        let n = (&mut reader)
            .take(line_limit + 1)
            .read_until(b'\n', &mut line)
            .map_err(error)?;
        if n == 0 {
            return Ok((records, false));
        }
        total = total.saturating_add(n as u64);
        if n as u64 > line_limit
            || total > bytes
            || line.last() != Some(&b'\n')
            || records.len() >= count
        {
            return Ok((records, true));
        }
        match serde_json::from_slice(&line) {
            Ok(record) => records.push(record),
            Err(_) => return Ok((records, true)),
        }
    }
}
pub(super) fn read(root: &Path) -> Result<Results, Error> {
    let (answers, damaged) = scan::<Answer>(
        &root.join("results.jsonl"),
        MAX_BYTES,
        MAX_LINE,
        MAX_ANSWERS,
    )?;
    let mut results = Results::default();
    for answer in answers {
        let j = Judgment {
            verdict: answer.judgment.verdict,
            count: answer.judgment.count,
            reason: answer.judgment.reason,
            note: answer.judgment.note.clone(),
        };
        if j.validate(answer.pieces).is_err()
            || answer.printer.len() > 256
            || answer.job_id.len() > 256
            || crate::history::parse_time(&answer.started_at).is_err()
            || crate::history::parse_time(&answer.recorded_at).is_err()
            || answer
                .filament_preset
                .as_ref()
                .is_some_and(|p| p.len() > 256 || p.chars().any(char::is_control))
            || answer.pieces.is_some_and(|p| p == 0 || p > MAX_COUNT)
        {
            results.warning = Some(WARNING.into());
            return Ok(results);
        }
        results.add(answer);
    }
    if damaged || results.answers.len() >= MAX_ANSWERS {
        results.warning = Some(WARNING.into());
    }
    Ok(results)
}
pub(super) async fn load(root: &Path) -> Result<Results, Error> {
    let root = root.to_owned();
    let work_root = root.clone();
    worker(&root, move || read(&work_root)).await
}
pub(super) async fn history(root: &Path) -> Result<Vec<Record>, Error> {
    let path = root.join("history.jsonl");
    worker(root, move || {
        let (records, damaged) = scan(&path, 160 << 20, 3072, MAX_HISTORY)?;
        if damaged { return Err(Error::Failed("Cannot read complete print history. Restore history.jsonl before judging prints or requesting result totals.".into())); }
        Ok(records)
    }).await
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
pub(super) async fn append(root: &Path, answer: Answer) -> Result<(), Error> {
    let disk_permit = permit(root, true)?;
    let root = root.to_owned();
    // Writes do not need a reader permit; a slow summary cannot block a judgment.
    tokio::task::spawn_blocking(move || {
        let _permit = disk_permit;
        let _lock = lock(&root, "results.lock")?;
        let results = read(&root)?;
        if results.warning.is_some() {
            return Err(error("damaged or full"));
        }
        append_line(&root, "results.jsonl", &answer)
    })
    .await
    .map_err(error)?
}
pub(super) async fn contexts(root: &Path) -> Result<BTreeMap<String, context::Context>, Error> {
    let path = root.join("result-context.jsonl");
    worker(root, move || {
        let (contexts, damaged) =
            scan::<context::Context>(&path, MAX_BYTES, MAX_LINE, MAX_HISTORY)?;
        if damaged {
            return Err(error("damaged result context"));
        }
        let mut by_job = BTreeMap::new();
        for context in contexts {
            context.validate()?;
            by_job.insert(context.job_id.clone(), context);
        }
        Ok(by_job)
    })
    .await
}
