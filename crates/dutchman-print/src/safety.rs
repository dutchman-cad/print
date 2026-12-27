//! Shared readiness, review, and bed clearance policy for every backend.

use crate::backend::{
    Backend, Error, Estimate, Job, JobState, JobSummary, Options, Printer, PrinterState, Reply,
};
use axum::body::Bytes;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::io::AsyncReadExt as _;
use tokio::sync::Mutex;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct State {
    #[serde(skip)]
    cleared: HashMap<String, bool>,
    #[serde(skip)]
    clearance: HashMap<String, (std::time::Duration, std::time::Duration)>,
    reviews: HashMap<String, Review>,
    #[serde(default)]
    stop_required: std::collections::HashSet<String>,
    #[serde(skip)]
    bed_reasons: HashMap<String, String>,
    /// For the queue list only: whether each printer needed a bed check at its last status
    /// read, or `None` if it was not idle. Start and matching never use this.
    #[serde(skip)]
    beds: Vec<(String, Option<bool>)>,
    #[serde(default)]
    job_names: HashMap<String, Option<String>>,
    #[serde(default)]
    terminal_seen: HashMap<String, bool>,
    #[serde(default)]
    observed: HashMap<String, (Option<String>, Option<String>)>,
}
impl State {
    fn note_bed(&mut self, printer: &str, bed: Option<bool>) {
        match self.beds.iter_mut().find(|(id, _)| id == printer) {
            Some(known) => known.1 = bed,
            None => self.beds.push((printer.into(), bed)),
        }
    }
}
// One receipt per printer lets a separate CLI process explain a confirmed Stop
// without rewriting the service's jobs or safety checkpoints.
#[derive(serde::Serialize, serde::Deserialize)]
struct StopReceipt {
    name: String,
    sent_at: String,
    #[serde(default)]
    requested_at: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Review {
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    slots: serde_json::Value,
    #[serde(default)]
    attempted: bool,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    project: serde_json::Value,
    #[serde(default)]
    spools: Vec<crate::spools::Usage>,
    printer: String,
    path: std::path::PathBuf,
    hash: String,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Clone)]
enum HistoryTask {
    Attributed(Box<HistoryTask>, crate::access::audit::Actor),
    Job(Box<Job>, Option<&'static str>),
    Clear(Box<crate::history::Record>),
    /// The jobs a Stop ended, and whether the printer took it.
    Stop(Vec<String>, bool),
    Poll(bool, Vec<crate::history::Record>),
    Started(String, String),
}

impl HistoryTask {
    fn base(&self) -> &Self {
        if let Self::Attributed(task, _) = self {
            task
        } else {
            self
        }
    }
    fn attributed(self, actor: Option<crate::access::audit::Actor>) -> Self {
        match actor {
            Some(actor) => Self::Attributed(Box::new(self), actor),
            None => self,
        }
    }
}

#[derive(Clone)]
pub struct Safety {
    inner: Arc<dyn Backend>,
    pub(crate) telemetry: Arc<crate::mqtt_status::Readings>,
    state: Arc<Mutex<State>>,
    stops: Arc<Mutex<HashMap<String, usize>>>,
    checkpoint_reviews: Arc<std::sync::Mutex<Option<HashMap<String, Review>>>>,
    barriers: Arc<std::sync::Mutex<HashMap<String, (u64, u64)>>>,
    // Stops sent or being sent whose history records are not marked yet, by printer.
    stopping: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    // Only Start takes these locks. Stop, cancel, pause, resume, clear, status,
    // and history must never wait on a pending Start.
    starts: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    history_pending: Arc<crate::history_pending::Pending>,
    history_poll: Arc<Mutex<()>>,
    // Prints found started when this run loaded them: their Start time, and when it first looked.
    history_awaiting: Arc<std::sync::Mutex<HashMap<String, Awaiting>>>,
    history_tasks: Arc<tokio::sync::Semaphore>,
    history_retry: Arc<std::sync::Mutex<std::collections::VecDeque<HistoryTask>>>,
    #[cfg(test)]
    checkpoint_hook: Arc<crate::history_pending::WriteHook>,
    store: Option<std::path::PathBuf>,
    history_root: Option<std::path::PathBuf>,
    kept: Option<crate::kept_files::Store>,
    history_log: Arc<crate::log_limit::LogLimit>,
    clock: Arc<dyn crate::simulated::Clock>,
    interval: std::time::Duration,
    expiry: std::time::Duration,
}
/// Counts one Stop as in flight until dropped, however that Stop ends.
struct Stopping {
    counts: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    printer: String,
}
impl Drop for Stopping {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = counts.get_mut(&self.printer) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.printer);
            }
        }
    }
}
struct StopGuard {
    safety: Safety,
    printer: String,
}
impl Drop for StopGuard {
    fn drop(&mut self) {
        if let Some(barrier) = self
            .safety
            .barriers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&self.printer)
        {
            barrier.1 = barrier.1.saturating_sub(1);
        }
    }
}
pub async fn file_bytes(path: &Path) -> Result<Bytes, Error> {
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|_| {
            Error::Refused("Prepared file is missing. Prepare and review it again.".into())
        })?
        .take((200 << 20) + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| Error::Unavailable)?;
    if bytes.len() > 200 << 20 {
        return Err(Error::Refused(
            "Prepared file exceeds 200 MiB. Prepare a smaller job.".into(),
        ));
    }
    Ok(bytes.into())
}
pub fn hash(bytes: &[u8]) -> String {
    hash_text(&Sha256::digest(bytes))
}
fn hash_text(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// Copy and hash bounded input without retaining its contents in memory.
/// The caller must cap the reader before passing untrusted input.
pub(crate) fn hash_stream(
    mut reader: impl std::io::Read,
    mut writer: impl std::io::Write,
) -> std::io::Result<(u64, String)> {
    let mut buffer = [0u8; 64 << 10];
    let mut hash = Sha256::new();
    let mut size = 0u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let chunk = buffer.get(..count).ok_or(std::io::ErrorKind::InvalidData)?;
        size = size
            .checked_add(count as u64)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        hash.update(chunk);
        writer.write_all(chunk)?;
    }
    Ok((size, hash_text(&hash.finalize())))
}
/// A saved file that is only slow to read is not damaged, so this names the disk and no backup.
pub(crate) const SLOW_READ: &str =
    "Reading the saved jobs takes too long. Check the disk with the private data folder.";
pub(crate) fn is_slow(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::TimedOut
}
pub(crate) async fn read_state(path: &Path) -> std::io::Result<Vec<u8>> {
    // Lazy confirmation reads hold the ledger mutex also needed by Stop.
    // Include opening the file: a FIFO or stuck filesystem can stall there too.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        // A stuck read keeps its worker thread until the disk answers, so it also keeps
        // this file's lock: retries must not use up the threads other work needs.
        let reading = file_lock(path, FileUse::Read).lock_owned().await;
        let path = path.to_owned();
        tokio::spawn(async move {
            let _reading = reading;
            let mut bytes = Vec::new();
            tokio::fs::File::open(path)
                .await?
                .take((16 << 20) + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > 16 << 20 {
                return Err(std::io::Error::other("State exceeds 16 MiB"));
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| std::io::Error::other("State read stopped"))?
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "State read timed out"))?
}
/// How long one state save may take. A disk that stops answering must not keep the
/// locks that Stop needs.
const SAVE_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether a save may still replace the file. The caller gives up by dropping this, and
/// the writer claims it just before the replacement, so only one of them wins.
struct SaveClaim(Arc<std::sync::atomic::AtomicBool>);
impl SaveClaim {
    fn take(claimed: &std::sync::atomic::AtomicBool) -> bool {
        !claimed.swap(true, std::sync::atomic::Ordering::SeqCst)
    }
}
impl Drop for SaveClaim {
    fn drop(&mut self) {
        Self::take(&self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FileUse {
    Read,
    Save,
}
type FileLocks = HashMap<(std::path::PathBuf, FileUse), Arc<Mutex<()>>>;

/// One reader and one writer per file: a stalled save keeps its temporary file to itself,
/// even after its caller stopped waiting.
fn file_lock(path: &Path, purpose: FileUse) -> Arc<Mutex<()>> {
    static LOCKS: std::sync::OnceLock<std::sync::Mutex<FileLocks>> = std::sync::OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry((path.to_owned(), purpose)).or_default().clone()
}

#[cfg(test)]
fn state_write_counts() -> &'static std::sync::Mutex<HashMap<std::path::PathBuf, usize>> {
    static COUNTS: std::sync::OnceLock<std::sync::Mutex<HashMap<std::path::PathBuf, usize>>> =
        std::sync::OnceLock::new();
    COUNTS.get_or_init(Default::default)
}
#[cfg(test)]
pub(crate) fn state_write_count(path: &Path) -> usize {
    state_write_counts()
        .lock()
        .unwrap()
        .get(path)
        .copied()
        .unwrap_or(0)
}

/// Replace private state only after its bytes have reached the filesystem. A save that
/// takes too long is refused, and then never replaces the file later.
pub(crate) async fn write_state(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut observation = crate::save_health::WriteObservation::new(path);
    let claimed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let claim = SaveClaim(claimed.clone());
    let (path, bytes) = (path.to_owned(), bytes.to_vec());
    // Keep the whole replacement on one blocking worker. Besides avoiding a
    // worker handoff per syscall, this keeps a paused runtime from advancing
    // its deadline between the filesystem operations. The async caller still
    // times out without releasing the writer's file lock.
    let writer = async move {
        // Wait before detaching: timed-out callers must not leave queued tasks
        // and copies of state behind a filesystem operation that never returns.
        let writing = file_lock(&path, FileUse::Save).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _writing = writing;
            replace_file(&path, &bytes, &claimed)
        })
        .await
    };
    let saved = tokio::time::timeout(SAVE_LIMIT, writer).await;
    drop(claim);
    let result = match saved {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(std::io::Error::other("State save stopped")),
        Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
    };
    observation.succeeded = result.is_ok();
    result
}

/// Windows refuses to replace a file while another program, such as a virus scanner, has it
/// open. That usually lasts milliseconds, so there it is tried again for up to half a second.
fn put_in_place(
    retry: bool,
    mut rename: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    // Access denied, and in use by another process.
    const IN_USE: [Option<i32>; 2] = [Some(5), Some(32)];
    for _ in 0..25 {
        match rename() {
            Err(error) if retry && IN_USE.contains(&error.raw_os_error()) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
    rename()
}

pub(crate) fn replace_file(
    path: &Path,
    bytes: &[u8],
    claimed: &std::sync::atomic::AtomicBool,
) -> std::io::Result<()> {
    use std::io::Write as _;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;
    if claimed.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    #[cfg(test)]
    {
        *state_write_counts()
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default() += 1;
    }
    let temporary = path.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if !SaveClaim::take(claimed) {
        let _ = std::fs::remove_file(&temporary);
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    put_in_place(cfg!(windows), || std::fs::rename(&temporary, path))?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[test]
    fn file_locks_are_kept_only_while_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let (used, unused) = (dir.path().join("used"), dir.path().join("unused"));
        let held = file_lock(&used, FileUse::Save);
        let dropped = Arc::downgrade(&file_lock(&unused, FileUse::Save));
        // The next request for any file forgets the locks nobody holds.
        assert!(Arc::ptr_eq(&held, &file_lock(&used, FileUse::Save)));
        assert!(dropped.upgrade().is_none());
        assert!(!Arc::ptr_eq(&held, &file_lock(&used, FileUse::Read)));
    }

    #[test]
    fn a_file_in_use_for_a_moment_is_still_replaced() {
        for code in [5, 32] {
            let mut tries = 0;
            let result = put_in_place(true, || {
                tries += 1;
                if tries < 4 {
                    return Err(std::io::Error::from_raw_os_error(code));
                }
                Ok(())
            });
            assert!(result.is_ok());
            assert_eq!(tries, 4);
        }
        // Other errors, and other systems, are not tried again.
        for (retry, code) in [(true, 2), (false, 5)] {
            let mut tries = 0;
            let result = put_in_place(retry, || {
                tries += 1;
                Err(std::io::Error::from_raw_os_error(code))
            });
            assert!(result.is_err());
            assert_eq!(tries, 1);
        }
        let mut tries = 0;
        let error = put_in_place(true, || {
            tries += 1;
            Err(std::io::Error::from_raw_os_error(32))
        });
        assert_eq!(error.unwrap_err().raw_os_error(), Some(32));
        assert_eq!(tries, 26);
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_saves_finish_before_the_virtual_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        for _ in 0..20 {
            write_state(&path, b"saved").await.unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"saved");
        }
    }

    #[tokio::test]
    async fn a_save_that_took_too_long_never_replaces_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let health = crate::save_health::SaveHealth::register(dir.path());
        let path = dir.path().join("state.json");
        assert!(health.failed_at().is_none());
        write_state(&path, b"first").await.unwrap();
        let lock = file_lock(&path, FileUse::Save);
        let stalled = lock.lock().await;
        let error = write_state(&path, b"too late").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(health.failed_at().is_some());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        drop(stalled);
        write_state(&path, b"newer").await.unwrap();
        assert!(health.failed_at().is_none());
        // The lock is fair, so the refused save has already had its turn.
        assert_eq!(std::fs::read(&path).unwrap(), b"newer");
        assert!(!path.with_extension("new").exists());
    }

    #[tokio::test]
    async fn a_refused_save_stops_before_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write_state(&path, b"kept").await.unwrap();
        let claimed = std::sync::atomic::AtomicBool::new(true);
        assert!(replace_file(&path, b"refused", &claimed).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
    }
}
impl Safety {
    pub fn new(inner: Arc<dyn Backend>) -> Self {
        Self {
            inner,
            telemetry: Arc::default(),
            state: Arc::new(Mutex::new(State::default())),
            stops: Arc::new(Mutex::new(HashMap::new())),
            checkpoint_reviews: Arc::default(),
            barriers: Arc::default(),
            stopping: Arc::default(),
            starts: Arc::new(Mutex::new(HashMap::new())),
            history_pending: Arc::new(crate::history_pending::Pending::default()),
            history_poll: Arc::new(Mutex::new(())),
            history_awaiting: Arc::default(),
            history_tasks: Arc::new(tokio::sync::Semaphore::new(64)),
            history_retry: Arc::default(),
            #[cfg(test)]
            checkpoint_hook: Arc::default(),
            store: None,
            history_root: None,
            kept: None,
            history_log: Arc::default(),
            clock: Arc::new(crate::simulated::SystemClock::default()),
            interval: std::time::Duration::from_secs(5),
            expiry: std::time::Duration::from_secs(900),
        }
    }
    pub(crate) fn care_root(&self) -> Option<&Path> {
        self.history_root.as_deref()
    }
    #[cfg(test)]
    pub(crate) async fn hold_history_records(&self) -> impl Sized + '_ {
        self.history_pending.records.lock().await
    }
    fn reviewed(&self, mut job: Job) -> Job {
        self.spool_notes(&mut job);
        self.review_cost(&mut job);
        self.add_repeat_note(&mut job);
        job
    }
    /// Cancel reads a job through here, so this never waits: while the history is busy, the
    /// answer simply has no cost.
    fn review_cost(&self, job: &mut Job) {
        let Some(settings) = self.inner.cost_settings(&job.printer) else {
            job.estimate.cost_filaments.clear();
            return;
        };
        let Ok(records) = self.history_pending.records.try_lock() else {
            return;
        };
        if let Some(estimate) = records.get(&job.id).and_then(|r| r.estimate.as_ref()) {
            job.estimate
                .cost_filaments
                .clone_from(&estimate.cost_filaments);
        }
        drop(records);
        job.estimate.cost = settings.estimate(&job.estimate).ok();
    }
    pub fn with_kept_files(mut self, store: crate::kept_files::Store) -> Self {
        store.recover();
        self.kept = Some(store);
        self
    }
    pub fn kept_files(&self) -> Option<&crate::kept_files::Store> {
        self.kept.as_ref()
    }
    /// Adds what changed since the job was first printed. Cancel looks its job up this way, so
    /// this never waits: a Start can hold the state for as long as its save takes. Without the
    /// state or its snapshot the job goes out without the note.
    fn add_repeat_note(&self, job: &mut Job) {
        let note = match self.state.try_lock() {
            Ok(state) => state.reviews.get(&job.id).and_then(|r| r.note.clone()),
            Err(_) => self
                .checkpoint_reviews
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|reviews| reviews.get(&job.id))
                .and_then(|r| r.note.clone()),
        };
        if let Some(note) = note {
            crate::kept_files::add_note(job, &note);
        }
    }
    pub async fn repeat_note(&self, id: &str, note: String) {
        if let Some(review) = self.state.lock().await.reviews.get_mut(id) {
            review.note = Some(note);
        }
    }
    pub async fn history_reports(
        &self,
        records: Vec<crate::history::Record>,
    ) -> Vec<crate::kept_files::History> {
        let results = if let Some(root) = &self.history_root {
            crate::results::decorate(root, records.clone()).await
        } else {
            Vec::new()
        };
        let mut rows = match self.kept.as_ref().filter(|store| store.enabled()) {
            Some(store) => store.reports(records).await,
            None => records
                .into_iter()
                .map(|record| crate::kept_files::History {
                    record,
                    result: None,
                    can_repeat: None,
                    repeat_reason: None,
                })
                .collect::<Vec<_>>(),
        };
        for (row, result) in rows.iter_mut().zip(results) {
            row.result = result.result;
        }
        rows
    }

    pub fn with_history(mut self, root: std::path::PathBuf) -> Self {
        self.history_root = Some(root);
        self
    }
    fn retain_history(&self, task: HistoryTask) {
        // Poll snapshots can be reconstructed from the pending map. Never retain
        // their potentially large copies in the bounded retry buffer.
        if matches!(task.base(), HistoryTask::Poll(..)) {
            return;
        }
        // Progress comes again with the next read, and must never replace a finished print here.
        if matches!(task.base(), HistoryTask::Job(job, _) if !matches!(
            job.state,
            JobState::Done | JobState::Cancelled | JobState::Failed | JobState::Ended
        )) {
            return;
        }
        let mut retry = self.history_retry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) =
            retry
                .iter_mut()
                .find(|existing| match (task.base(), existing.base()) {
                    (HistoryTask::Job(job, _), HistoryTask::Job(old, _)) => job.id == old.id,
                    (HistoryTask::Started(id, _), HistoryTask::Started(old, _)) => id == old,
                    (HistoryTask::Stop(ids, sent), HistoryTask::Stop(old, old_sent)) => {
                        ids == old && sent == old_sent
                    }
                    _ => false,
                })
        {
            *existing = task;
            return;
        }
        if retry.len() < 5000 {
            retry.push_back(task);
        } else {
            // Stop queues history through here: never write while holding the retry lock.
            drop(retry);
            crate::history::log_error();
        }
    }
    fn retry_history(&self) {
        let tasks = {
            let mut retry = self.history_retry.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *retry)
        };
        for task in tasks {
            self.queue_history(task);
        }
    }
    fn queue_history(&self, task: HistoryTask) {
        let (task, actor) = match task {
            HistoryTask::Attributed(task, actor) => (*task, Some(actor)),
            task => (task, crate::access::audit::current()),
        };
        let actor = if matches!(task, HistoryTask::Poll(..)) {
            None
        } else {
            actor
        };
        if self.history_root.is_none() {
            return;
        }
        let Ok(permit) = self.history_tasks.clone().try_acquire_owned() else {
            self.retain_history(task.attributed(actor));
            return;
        };
        let safety = self.clone();
        tokio::spawn(crate::access::audit::scope(actor.clone(), async move {
            let _permit = permit;
            let retry = task.clone();
            let result: Result<(), Error> = async {
                match task {
                    HistoryTask::Attributed(..) => Err(Error::Failed(
                        "Cannot record who acted. Printer actions are unaffected.".into(),
                    )),
                    HistoryTask::Job(job, outcome) => safety.record_job(&job, outcome).await,
                    HistoryTask::Clear(mut record) => {
                        crate::access::audit::mark(&mut record);
                        if let Some(root) = &safety.history_root {
                            safety.append_history(root, &record).await?;
                        }
                        Ok(())
                    }
                    HistoryTask::Stop(ids, sent) => {
                        for id in ids {
                            let job = match safety.inner.job(&id).await {
                                // An old job may be gone once Stop has ended it.
                                Err(Error::NotFound) if sent => {
                                    Ok(ended_job(&id, JobState::Cancelled))
                                }
                                job => job,
                            };
                            safety.log_history_read(&id, job.as_ref().err()).await;
                            let job = job?;
                            safety.record_job(&job, None).await?;
                        }
                        Ok(())
                    }
                    HistoryTask::Started(id, time) => {
                        let mut records = safety.history_pending.records.lock().await;
                        if let Some(record) = records.get_mut(&id) {
                            record.started_at = Some(time);
                            crate::access::audit::mark(record);
                            safety.checkpoint_history(&records);
                        }
                        Ok(())
                    }
                    HistoryTask::Poll(restarting, records) => {
                        safety.poll_history_records(restarting, records).await
                    }
                }
            }
            .await;
            // Each failure was logged where it happened, once per change.
            if result.is_err() {
                safety.retain_history(retry.attributed(actor));
            }
        }));
    }
    /// A retried history task reads the job on every poll while its printer is away.
    async fn log_history_read(&self, id: &str, error: Option<&Error>) {
        use crate::log_limit::Problem;
        let printer = self
            .history_pending
            .records
            .lock()
            .await
            .get(id)
            .map(|record| record.printer.clone());
        let subject = match printer {
            Some(printer) => format!("job {id} on {printer}"),
            None => format!("job {id}"),
        };
        let now = self.clock.now();
        match error {
            Some(error) => {
                self.history_log
                    .failed(Problem::Read, id, &subject, &error.to_string(), now)
            }
            None => self.history_log.recovered(Problem::Read, id, &subject, now),
        }
    }
    /// A record that cannot be stored is retried on every poll.
    async fn append_history(
        &self,
        root: &std::path::Path,
        record: &crate::history::Record,
    ) -> Result<(), Error> {
        use crate::log_limit::Problem;
        let result = crate::history::append(root, record).await;
        let printer = &record.printer;
        let now = self.clock.now();
        match &result {
            Ok(()) => self
                .history_log
                .recovered(Problem::Write, printer, printer, now),
            Err(error) => {
                self.history_log
                    .failed(Problem::Write, printer, printer, &error.to_string(), now)
            }
        }
        result
    }
    fn record_job_best_effort(&self, job: &Job) {
        // A running job matters only for the cost of a print that is stopped later.
        if matches!(
            job.state,
            JobState::Done | JobState::Cancelled | JobState::Failed | JobState::Ended
        ) || (job.progress.is_some() && self.inner.cost_settings(&job.printer).is_some())
        {
            self.queue_history(HistoryTask::Job(Box::new(job.clone()), None));
        }
    }
    pub async fn poll_history_best_effort(&self, restarting: bool) {
        self.retry_history();
        let records = self.history_records(restarting).await;
        self.queue_history(HistoryTask::Poll(restarting, records));
    }
    /// Waits for in-flight history writes. Only history reads and CLI shutdown
    /// call this barrier; machine actions and status reads never call it.
    pub async fn flush_history(&self) {
        let permits = self.history_tasks.clone().acquire_many_owned(64).await;
        drop(permits);
        self.history_pending.flush().await;
    }
    fn history_pending_path(&self) -> Option<std::path::PathBuf> {
        let root = self.history_root.as_ref()?;
        match &self.store {
            Some(store) if store.file_name().is_some_and(|name| name != "safety.json") => {
                Some(store.with_extension("history-pending.json"))
            }
            _ => Some(root.join("history-pending.json")),
        }
    }
    fn checkpoint_history(&self, records: &crate::history_pending::Records) {
        if let Some(path) = self.history_pending_path() {
            self.history_pending.changed(&path, records);
        }
    }
    #[cfg(test)]
    pub(crate) fn history_write_hook(&self) -> Arc<crate::history_pending::WriteHook> {
        self.history_pending.hook.clone()
    }
    fn stop_receipt_path(&self, printer: &str) -> Option<std::path::PathBuf> {
        self.history_root
            .as_ref()
            .map(|root| root.join(format!("stop-{}.json", hash(printer.as_bytes()))))
    }
    // Withdraw only this invocation's mark. Concurrent sent or pending Cancels
    // retain their own marks, including when they finish before this refusal.
    async fn withdraw_cancel(&self, id: &str) {
        let mut stops = self.stops.lock().await;
        if let Some(count) = stops.get_mut(id) {
            if *count > 1 {
                *count -= 1;
            } else {
                stops.remove(id);
            }
        }
    }

    async fn stopped_elsewhere(&self, record: &crate::history::Record) -> bool {
        let Some(path) = self.stop_receipt_path(&record.printer) else {
            return false;
        };
        let Ok(bytes) = read_state(&path).await else {
            return false;
        };
        receipt_matches(
            &bytes,
            record.file_name.as_deref(),
            record.started_at.as_deref(),
        )
    }

    async fn record_job(&self, job: &Job, outcome: Option<&str>) -> Result<(), Error> {
        let Some(root) = &self.history_root else {
            return Ok(());
        };
        // Losing track of a print never overrides a Stop or Cancel.
        let lost = outcome == Some("unresolved_after_restart");
        if lost && self.stops.lock().await.contains_key(&job.id) {
            return Ok(());
        }
        // Stop marks its records under the same lock before it leaves flight, so a record read
        // here is either already marked or has its Stop still in flight.
        let (mut record, stopping) = {
            let records = self.history_pending.records.lock().await;
            let Some(record) = records.get(&job.id).cloned() else {
                return Ok(());
            };
            let stopping = self.stop_in_flight(&record.printer);
            (record, stopping)
        };
        if let Some(progress) = job
            .progress
            .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
        {
            record.progress = Some(progress);
        }
        crate::cost_history::observe(root, &record, job, self.inner.as_ref()).await;
        let terminal = match job.state {
            JobState::Done => "done",
            JobState::Cancelled => "cancelled",
            JobState::Failed => "failed",
            JobState::Ended => "ended",
            _ => {
                let mut records = self.history_pending.records.lock().await;
                if let Some(pending) = records.get_mut(&job.id) {
                    if pending.progress != record.progress {
                        pending.progress = record.progress;
                        self.checkpoint_history(&records);
                    }
                }
                return Ok(());
            }
        };
        if lost && stopping {
            return Ok(());
        }
        // The printer can report the job ended before its Stop returns. Leave the record
        // pending: the Stop's own history task, or the next poll, writes the outcome.
        if stopping && outcome.is_none() && terminal == "cancelled" && record.outcome != "stopped" {
            return Ok(());
        }
        let stopped = terminal == "cancelled"
            && (record.outcome == "stopped" || self.stopped_elsewhere(&record).await);
        if !(lost && record.outcome == "stopped") {
            record.outcome = outcome
                .unwrap_or(if stopped { "stopped" } else { terminal })
                .into();
        }
        record.statistics.reason = crate::statistics::Metadata::reason(job.detail.as_deref());
        crate::access::audit::mark(&mut record);
        record.ended_at = crate::history::now();
        record.duration_seconds = record.started_at.as_deref().and_then(|start| {
            let start = crate::history::parse_time(start).ok()?;
            let end = crate::history::parse_time(&record.ended_at).ok()?;
            u64::try_from((end - start).whole_seconds()).ok()
        });
        // Full filament metadata stays in the private cost snapshot, keeping journal lines bounded.
        if let Some(estimate) = &mut record.estimate {
            estimate.cost_filaments.clear();
        }
        self.append_history(root, &record).await?;
        let mut records = self.history_pending.records.lock().await;
        // An older result must not remove a new execution of the same job id.
        if records
            .get(&job.id)
            .is_some_and(|pending| pending.started_at == record.started_at)
        {
            records.remove(&job.id);
            self.checkpoint_history(&records);
        }
        Ok(())
    }
    /// Polling only reads backend jobs; it never sends machine commands.
    pub async fn poll_history(&self, restarting: bool) -> Result<(), Error> {
        self.retry_history();
        if self.history_root.is_none() {
            return Ok(());
        }
        let records = self.history_records(restarting).await;
        self.poll_history_records(restarting, records).await
    }
    async fn history_records(&self, restarting: bool) -> Vec<crate::history::Record> {
        let records = self.history_pending.records.lock().await;
        // Forget prints that were recorded or whose job id has been used again.
        self.history_awaiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, (started, _)| {
                records
                    .get(id)
                    .is_some_and(|record| record.started_at.as_ref() == Some(started))
            });
        records
            .values()
            .filter(|r| restarting || r.started_at.is_some())
            .cloned()
            .collect()
    }

    async fn poll_history_records(
        &self,
        restarting: bool,
        records: Vec<crate::history::Record>,
    ) -> Result<(), Error> {
        let _poll = if restarting {
            self.history_poll.lock().await
        } else {
            match self.history_poll.try_lock() {
                Ok(lock) => lock,
                Err(_) => return Ok(()),
            }
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        use futures_util::StreamExt as _;
        let reads = futures_util::stream::iter(records)
            .map(|record| async move {
                let since = self.awaiting_since(&record, restarting);
                let result = match record.job_id.as_deref() {
                    Some(id) => {
                        let read = self.history_read(&record.printer, id, since.is_some());
                        tokio::time::timeout_at(deadline, read).await
                    }
                    None => Ok(Err(Error::NotFound)),
                };
                (record, since, result)
            })
            .buffer_unordered(64);
        tokio::pin!(reads);
        while let Some((record, since, result)) = reads.next().await {
            let Some(id) = record.job_id.as_deref() else {
                continue;
            };
            match result {
                Ok(Ok(mut job)) => {
                    if since.is_some() && job.state == JobState::Ready {
                        job.state = JobState::Ended;
                        self.record_job(&job, Some("unresolved_after_restart"))
                            .await?;
                    } else {
                        self.record_job(&job, None).await?;
                    }
                }
                Ok(Err(Error::NotFound)) if record.outcome == "stopped" => {
                    self.record_job(&ended_job(id, JobState::Cancelled), None)
                        .await?;
                }
                Ok(Err(Error::NotFound)) if record.started_at.is_none() => {
                    let mut records = self.history_pending.records.lock().await;
                    if records
                        .get(id)
                        .is_some_and(|current| current.started_at.is_none())
                    {
                        records.remove(id);
                        self.checkpoint_history(&records);
                    }
                }
                // The backend answers and no longer has the job.
                Ok(Err(Error::NotFound)) if since.is_some() => {
                    let job = ended_job(id, JobState::Ended);
                    self.record_job(&job, Some("unresolved_after_restart"))
                        .await?;
                }
                // Anything else says nothing about the print: keep it pending, up to a limit.
                _ if since.is_some_and(|since| self.gave_up(&record, since)) => {
                    if record.outcome == "stopped" {
                        self.record_job(&ended_job(id, JobState::Cancelled), None)
                            .await?;
                    } else {
                        let job = ended_job(id, JobState::Ended);
                        self.record_job(&job, Some("unresolved_after_restart"))
                            .await?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn awaiting_since(
        &self,
        record: &crate::history::Record,
        restarting: bool,
    ) -> Option<std::time::Duration> {
        let started = record.started_at.as_ref()?;
        let id = record.job_id.as_ref()?;
        let mut awaiting = self
            .history_awaiting
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if restarting {
            awaiting
                .entry(id.clone())
                .or_insert_with(|| (started.clone(), self.clock.now()));
        }
        awaiting
            .get(id)
            .filter(|(first, _)| first == started)
            .map(|(_, since)| *since)
    }
    async fn history_read(&self, printer: &str, id: &str, restored: bool) -> Result<Job, Error> {
        let job = self.inner.job(id).await?;
        if !restored || job.state != JobState::Ready {
            return Ok(job);
        }
        // Some backends answer with the saved job while the printer is out of reach.
        if self.inner.printer(printer).await?.state == PrinterState::Offline {
            return Err(Error::Unavailable);
        }
        self.inner.job(id).await
    }
    fn gave_up(&self, record: &crate::history::Record, since: std::time::Duration) -> bool {
        if self.clock.now().saturating_sub(since) < UNRESOLVED_GRACE {
            return false;
        }
        let time = |text: &str| crate::history::parse_time(text).ok();
        record
            .started_at
            .as_deref()
            .and_then(time)
            .zip(time(&crate::history::now()))
            .is_some_and(|(start, now)| (now - start).whole_days() >= UNRESOLVED_DAYS)
    }
    pub async fn history_source(&self, id: &str, source: &str) -> Result<(), Error> {
        let mut records = self.history_pending.records.lock().await;
        if let Some(record) = records.get_mut(id) {
            let label = crate::history::label(source);
            if record.printer_kind == "simulated" {
                record.file_name = Some(label.clone());
            }
            record.source = Some(label);
            self.checkpoint_history(&records);
        }
        Ok(())
    }
    pub fn timing(
        mut self,
        clock: Arc<dyn crate::simulated::Clock>,
        interval: std::time::Duration,
        expiry: std::time::Duration,
    ) -> Self {
        self.clock = clock;
        self.interval = interval;
        self.expiry = expiry;
        self
    }
    /// The task owns only a weak reference; dropping the server stops polling.
    pub fn monitor(self: &Arc<Self>) {
        self.monitor_history();
        let weak = Arc::downgrade(self);
        let interval = self.interval;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(safety) = weak.upgrade() else { break };
                let ids: Vec<_> = safety
                    .state
                    .lock()
                    .await
                    .cleared
                    .iter()
                    .filter(|(_, held)| **held)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    let _ = safety.fresh(&id).await;
                }
            }
        });
    }
    // History reads must not delay the existing bed-clear polling cadence.
    /// Adds what is known about the spools to a job. Cancel looks its job up this way, so this
    /// never waits: a Start can hold the state for as long as its save takes. Without the state
    /// or its snapshot the job goes out without the notes.
    fn spool_notes(&self, job: &mut Job) {
        let spools = match self.state.try_lock() {
            Ok(state) => state.reviews.get(&job.id).map(|r| r.spools.clone()),
            Err(_) => self
                .checkpoint_reviews
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|reviews| reviews.get(&job.id))
                .map(|r| r.spools.clone()),
        };
        if let Some(spools) = spools {
            job.estimate.spools = spools;
            crate::spools::append_notes(&mut job.estimate);
        }
    }
    fn monitor_history(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let interval = self.interval;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(safety) = weak.upgrade() else { break };
                // Failures are logged where they happen, once per change.
                let _ = safety.poll_history(false).await;
                if let Some(root) = &safety.history_root {
                    if crate::spools::change(root, crate::spools::Change::List)
                        .await
                        .is_err()
                    {
                        log_line!("Cannot update spool accounting. Run spool list to check it; printer controls are unaffected.");
                    }
                }
            }
        });
    }
    // This guard never spans an await or waits for a Start/backend operation.
    fn barrier(&self, printer: &str) -> (u64, u64) {
        self.barriers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(printer)
            .copied()
            .unwrap_or_default()
    }
    fn mark_stopping(&self, printer: &str) -> Stopping {
        let mut counts = self.stopping.lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.entry(printer.into()).or_default();
        *count = count.saturating_add(1);
        Stopping {
            counts: self.stopping.clone(),
            printer: printer.into(),
        }
    }
    fn stop_in_flight(&self, printer: &str) -> bool {
        self.stopping
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(printer)
    }
    fn block_printer(&self, printer: &str) -> StopGuard {
        let mut barriers = self.barriers.lock().unwrap_or_else(|e| e.into_inner());
        let barrier = barriers.entry(printer.into()).or_default();
        barrier.0 = barrier.0.saturating_add(1);
        barrier.1 = barrier.1.saturating_add(1);
        StopGuard {
            safety: self.clone(),
            printer: printer.into(),
        }
    }
    pub async fn review_digest(&self, id: Option<&str>) -> Result<Option<String>, Error> {
        let Some(id) = id else { return Ok(None) };
        let review = match self.state.try_lock() {
            Ok(state) => state.reviews.get(id).cloned(),
            Err(_) => {
                let snapshot = self
                    .checkpoint_reviews
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|reviews| reviews.get(id).cloned());
                match snapshot {
                    Some(review) => review,
                    None => self.state.lock().await.reviews.get(id).cloned(),
                }
            }
        };
        let Some(review) = review else {
            return Ok(None);
        };
        let digest = hash(&file_bytes(&review.path).await?);
        if digest != review.hash {
            return Err(Error::Refused(
                "Prepared file changed. Prepare and review the job again.".into(),
            ));
        }
        Ok(Some(digest))
    }
    /// Cancel reads waiting jobs through here, so this never waits for a save. While the state is
    /// busy without a snapshot, the backend's own record of attempts still decides.
    fn known_attempted(&self, id: &str) -> bool {
        match self.state.try_lock() {
            Ok(state) => state.reviews.get(id).is_some_and(|r| r.attempted),
            Err(_) => self
                .checkpoint_reviews
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|reviews| reviews.get(id))
                .is_some_and(|r| r.attempted),
        }
    }
    pub(crate) async fn start_attempted(&self, id: Option<&str>) -> bool {
        let Some(id) = id else { return false };
        self.state
            .lock()
            .await
            .reviews
            .get(id)
            .is_some_and(|r| r.attempted)
    }
    pub(crate) async fn project_review(
        &self,
        id: &str,
        review: serde_json::Value,
    ) -> Result<(), Error> {
        let mut state = self.state.lock().await;
        state.reviews.get_mut(id).ok_or(Error::NotFound)?.project = review;
        self.checkpoint(&state).await
    }
    pub(crate) async fn inherit_project(&self, source: &str, target: &str) -> Result<(), Error> {
        if source == target {
            return Ok(());
        }
        let review = self
            .state
            .lock()
            .await
            .reviews
            .get(source)
            .ok_or(Error::NotFound)?
            .project
            .clone();
        self.project_review(target, review).await
    }
    pub fn with_store(mut self, path: std::path::PathBuf) -> Self {
        self.store = Some(path);
        self
    }
    /// Stop confirmations need live identity, without waiting for readiness storage.
    pub(crate) async fn control_printer(&self, id: &str) -> Result<Printer, Error> {
        tokio::time::timeout(std::time::Duration::from_secs(4), self.inner.printer(id))
            .await
            .map_err(|_| Error::Unavailable)?
    }
    async fn checkpoint(&self, state: &State) -> Result<(), Error> {
        if let Some(path) = &self.store {
            // The caller holds state unchanged through this save. Publish only its
            // reviews so a fresh Stop/Cancel confirmation can still validate input.
            struct Snapshot<'a>(&'a std::sync::Mutex<Option<HashMap<String, Review>>>);
            impl Drop for Snapshot<'_> {
                fn drop(&mut self) {
                    *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
            }
            *self
                .checkpoint_reviews
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(state.reviews.clone());
            let _snapshot = Snapshot(&self.checkpoint_reviews);
            let bytes = self
                .history_pending
                .safety_bytes(state)
                .map_err(|_| Error::NotSaved)?;
            #[cfg(test)]
            self.checkpoint_hook.before_write().await;
            write_state(path, &bytes)
                .await
                .map_err(|_| Error::NotSaved)?;
        }
        Ok(())
    }
    pub async fn restore(&self, path: &Path) -> Result<(), String> {
        match read_state(path).await {
            Ok(bytes) if bytes.len() <= 16 << 20 => {
                let mut state = parse_safety(&bytes)?;
                // A process may have died while Stop was in flight, before its
                // checkpoint. Restored jobs always require a new bed check.
                state.stop_required.extend(state.reviews.values().map(|r| r.printer.clone()));
                state.bed_reasons = state.stop_required.iter().map(|id| (id.clone(),
                    "The service restarted. Check the bed, then confirm it is clear.".into())).collect();
                *self.state.lock().await = state;
                if let Some(pending) = self.history_pending_path() {
                    self.history_pending.restore(&pending, Some(&bytes)).await;
                }
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(pending) = self.history_pending_path() {
                    self.history_pending.restore(&pending, None).await;
                }
                Ok(())
            }
            Err(e) if is_slow(&e) => Err(SLOW_READ.into()),
            _ => Err("Cannot read safety.json. Check the private data folder and restore a valid backup.".into()),
        }
    }
    pub async fn save(&self, path: &Path) -> Result<(), String> {
        let state = self.state.lock().await;
        let bytes = self
            .history_pending
            .safety_bytes(&*state)
            .map_err(|_| "Cannot save safety state.")?;
        write_state(path, &bytes)
            .await
            .map_err(|_| "Cannot save safety state.".into())
    }

    fn observe(&self, state: &mut State, printers: &mut [Printer]) {
        let now = self.clock.now();
        for printer in printers {
            let observation = (printer.job_id.clone(), printer.detail.clone());
            let terminal_changed = printer.needs_clearing == Some(true)
                && (state.observed.get(&printer.id) != Some(&observation)
                    || !state
                        .terminal_seen
                        .get(&printer.id)
                        .copied()
                        .unwrap_or(false));
            state
                .terminal_seen
                .insert(printer.id.clone(), printer.needs_clearing == Some(true));
            let identity_changed = state
                .observed
                .get(&printer.id)
                .is_some_and(|old| old != &observation)
                || state
                    .job_names
                    .get(&printer.id)
                    .is_some_and(|old| old != &printer.job_name);
            state
                .job_names
                .insert(printer.id.clone(), printer.job_name.clone());
            state.observed.insert(printer.id.clone(), observation);
            let cleared = state.cleared.entry(printer.id.clone()).or_insert(false);
            let late = state
                .clearance
                .get(&printer.id)
                .is_none_or(|(created, last)| {
                    now.saturating_sub(*created) >= self.expiry
                        || now.saturating_sub(*last) > self.interval * 2
                });
            if printer.state != PrinterState::Idle || terminal_changed || identity_changed || late {
                *cleared = false;
            }
            if *cleared {
                if let Some((_, last)) = state.clearance.get_mut(&printer.id) {
                    *last = now;
                }
            }
            printer.needs_clearing_reason = state.bed_reasons.get(&printer.id).cloned();
            printer.needs_clearing = Some(
                self.barrier(&printer.id).1 != 0
                    || state.stop_required.contains(&printer.id)
                    || (!*cleared && !self.inner.bed_ready(&printer.id, printer.detail.as_deref())),
            );
            let bed = printer
                .needs_clearing
                .filter(|_| printer.state == PrinterState::Idle);
            state.note_bed(&printer.id, bed);
            self.telemetry.observe(printer);
        }
    }
    /// Which printers need a bed check (`true`) or can take a job (`false`), as last seen and in
    /// configuration order. Reads no printer, so this is a hint for lists, never a permission.
    pub(crate) async fn beds(&self) -> Vec<(String, bool)> {
        let state = self.state.lock().await;
        let required = |id: &str| self.barrier(id).1 != 0 || state.stop_required.contains(id);
        let mut beds: Vec<_> = state
            .beds
            .iter()
            .filter_map(|(id, bed)| {
                if required(id) {
                    Some((id.clone(), true))
                } else {
                    bed.map(|bed| (id.clone(), bed))
                }
            })
            .collect();
        // After a restart these need a check before anything has read their status.
        let mut unread: Vec<_> = state
            .stop_required
            .iter()
            .filter(|id| !state.beds.iter().any(|(known, _)| known == *id))
            .map(|id| (id.clone(), true))
            .collect();
        unread.sort();
        beds.extend(unread);
        beds
    }
    async fn fresh(&self, id: &str) -> Result<Printer, Error> {
        let mut printer =
            match tokio::time::timeout(self.interval * 2, self.inner.printer(id)).await {
                Ok(Ok(printer)) => printer,
                _ => {
                    let mut state = self.state.lock().await;
                    state.cleared.insert(id.into(), false);
                    state.clearance.remove(id);
                    state.note_bed(id, None);
                    return Err(Error::Unavailable);
                }
            };
        self.observe(
            &mut *self.state.lock().await,
            std::slice::from_mut(&mut printer),
        );
        Ok(printer)
    }
}
impl Backend for Safety {
    fn statistics_slicer(&self, printer: &str) -> Option<String> {
        self.inner.statistics_slicer(printer)
    }
    fn plate_bed(&self, printer: &str) -> Result<crate::plates::Bed, Error> {
        self.inner.plate_bed(printer)
    }
    fn plate_slicer(
        &self,
        printer: &str,
    ) -> Option<(crate::slicer::Config, crate::config::Printer)> {
        self.inner.plate_slicer(printer)
    }
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(printer)
    }
    fn queue_setup(&self, printer: &str) -> Option<String> {
        self.inner.queue_setup(printer)
    }
    fn check_sliced<'a>(
        &'a self,
        files: &'a str,
        file: &'a Path,
        source: &'a str,
        printer: &'a str,
        options: &'a Options,
        fresh: bool,
    ) -> Reply<'a, ()> {
        self.inner
            .check_sliced(files, file, source, printer, options, fresh)
    }
    fn sliced_fit(&self, files: &str, printer: &str) -> Option<Result<(), String>> {
        self.inner.sliced_fit(files, printer)
    }

    fn controls(&self, printer: &str) -> Vec<&'static str> {
        self.inner.controls(printer)
    }
    fn check_action(&self, printer: &str, action: &str) -> Result<(), Error> {
        self.inner.check_action(printer, action)
    }
    fn shutdown(&self) -> Reply<'_, ()> {
        Box::pin(async move {
            let kept = async {
                if let Some(store) = &self.kept {
                    store.flush().await;
                }
            };
            let (result, (), ()) = tokio::join!(self.inner.shutdown(), self.flush_history(), kept);
            result
        })
    }

    fn review_action<'a>(
        &'a self,
        action: &'a str,
        printer: &'a str,
        job: Option<&'a str>,
    ) -> Reply<'a, ()> {
        self.inner.review_action(action, printer, job)
    }
    fn printer<'a>(&'a self, id: &'a str) -> Reply<'a, Printer> {
        Box::pin(async move { self.fresh(id).await })
    }
    fn check_control(&self, printer: &str) -> Result<(), Error> {
        self.inner.check_control(printer)
    }
    fn check_stl(&self, printer: &str, options: &Options) -> Result<(), Error> {
        self.inner.check_stl(printer, options)
    }
    fn check_gcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        self.inner.check_gcode(printer, options)
    }
    fn check_bgcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        self.inner.check_bgcode(printer, options)
    }

    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async {
            let mut printers =
                match tokio::time::timeout(self.interval * 2, self.inner.printers()).await {
                    Ok(Ok(printers)) => printers,
                    _ => {
                        let mut state = self.state.lock().await;
                        state.cleared.clear();
                        state.clearance.clear();
                        state.beds.clear();
                        return Err(Error::Unavailable);
                    }
                };
            let mut state = self.state.lock().await;
            state.beds.clear();
            self.observe(&mut state, &mut printers);
            drop(state);
            Ok(printers)
        })
    }
    fn clear<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            self.inner.check_action(id, "clear")?;
            let epoch = self.barrier(id);
            let printer = self.fresh(id).await?;
            let mut state = self.state.lock().await;
            if state.observed.get(id) != Some(&(printer.job_id.clone(), printer.detail.clone())) {
                return Err(Error::Refused(
                    "The printer changed. Read fresh status before acknowledging its bed.".into(),
                ));
            }
            if printer.state != PrinterState::Idle {
                return Err(Error::Refused(format!(
                    "{} is not idle. Wait before acknowledging its bed.",
                    printer.name
                )));
            }
            self.inner.clear(id).await?;
            if self.inner.latches_terminal_reports(id) {
                state.terminal_seen.insert(id.into(), false);
            }
            // Only a fresh post-Stop acknowledgement releases the barrier.
            {
                let mut barriers = self.barriers.lock().unwrap_or_else(|e| e.into_inner());
                if barriers.get(id).copied().unwrap_or_default() != epoch || epoch.1 != 0 {
                    return Err(Error::Refused(
                        "Stop is pending. Read fresh status and acknowledge the bed again.".into(),
                    ));
                }
                // Retain the generation so an older Start cannot become valid again.
                barriers.entry(id.into()).or_default().1 = 0;
            }
            state.stop_required.remove(id);
            state.bed_reasons.remove(id);
            state.cleared.insert(id.into(), true);
            state.note_bed(id, Some(false));
            state
                .clearance
                .insert(id.into(), (self.clock.now(), self.clock.now()));
            self.checkpoint(&state).await?;
            drop(state);
            self.queue_history(HistoryTask::Clear(Box::new(crate::history::Record {
                cost: None,
                statistics: Default::default(),
                progress: None,
                who: None,
                printer: id.into(),
                printer_kind: self.inner.printer_kind(id).into(),
                job_id: None,
                job_name: None,
                file_name: None,
                file_size: None,
                source: None,
                outcome: "bed_clear".into(),
                started_at: None,
                ended_at: crate::history::now(),
                duration_seconds: None,
                estimate: None,
            })));
            Ok(())
        })
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async move {
            let digest = hash(&file_bytes(path).await?);
            let filament = options.filament_profile.clone().or_else(|| {
                self.inner
                    .queue_profile(printer)
                    .and_then(|(_, o)| o.filament_profile)
            });
            let slots = if options.slot_map.is_some() {
                crate::slots::start::capture(
                    options.slot_map.as_deref(),
                    self.inner.printer(printer).await?.slots,
                )?
            } else {
                serde_json::Value::Null
            };
            let metadata_options = options.clone();
            let selected = options
                .filament_profile
                .clone()
                .or_else(|| self.inner.cost_settings(printer).and_then(|s| s.profile));
            let mut estimate = self.inner.prepare(id, path, printer, options).await?;
            if let Some(settings) = self.inner.cost_settings(printer) {
                crate::cost_history::profile(&mut estimate, selected.as_deref());
                estimate.cost = settings.estimate(&estimate).ok();
            } else {
                estimate.cost_filaments.clear();
            }
            if let Some(root) = &self.history_root {
                crate::spools::review(root, printer, &mut estimate).await;
            }
            let saved_options = metadata_options.clone();
            if let Some(store) = &self.kept {
                let mut options = saved_options;
                if !estimate.sliced {
                    if let Some((_, defaults)) = self.inner.queue_profile(printer) {
                        options.printer_profile =
                            options.printer_profile.or(defaults.printer_profile);
                        options.print_profile = options.print_profile.or(defaults.print_profile);
                        options.filament_profile =
                            options.filament_profile.or(defaults.filament_profile);
                    }
                }
                options.name = self.inner.job(id).await.ok().map(|job| job.name);
                store
                    .remember(id, path, printer, options, digest.clone())
                    .await;
            }
            if let Some(root) = &self.history_root {
                crate::results::context::prepared(
                    root,
                    id,
                    filament,
                    estimate.sliced,
                    self.inner.as_ref(),
                )
                .await;
            }
            let record = if self.history_root.is_some() {
                let record = async {
                    let name = crate::history::label(&self.inner.job(id).await?.name);
                    let source = crate::history::label(
                        &path.file_name().unwrap_or_default().to_string_lossy(),
                    );
                    let (file_name, file_size) = match self.inner.history_file(id).await? {
                        Some(file) => file,
                        None => (
                            source.clone(),
                            tokio::fs::metadata(path)
                                .await
                                .map_err(|_| Error::Unavailable)?
                                .len(),
                        ),
                    };
                    Ok::<_, Error>(crate::history::Record {
                        statistics: crate::statistics::Metadata::prepared(
                            self.inner.as_ref(),
                            printer,
                            &metadata_options,
                            estimate.sliced,
                        ),
                        progress: None,
                        cost: None,
                        who: None,
                        printer: printer.into(),
                        printer_kind: self.inner.printer_kind(printer).into(),
                        job_id: Some(id.into()),
                        job_name: Some(name),
                        file_name: Some(crate::history::label(&file_name)),
                        file_size: Some(file_size),
                        source: Some(source),
                        outcome: String::new(),
                        started_at: None,
                        ended_at: String::new(),
                        duration_seconds: None,
                        estimate: Some({
                            let mut value = crate::spools::history_estimate(&estimate);
                            value.cost = None;
                            value
                        }),
                    })
                }
                .await;
                match record {
                    Ok(record) => Some(record),
                    Err(_) => {
                        crate::history::log_error();
                        None
                    }
                }
            } else {
                None
            };
            let mut state = self.state.lock().await;
            state.reviews.insert(
                id.into(),
                Review {
                    slots,
                    attempted: false,
                    project: serde_json::Value::Null,
                    spools: estimate.spools.clone(),
                    printer: printer.into(),
                    path: path.into(),
                    hash: digest,
                    note: None,
                },
            );
            drop(state);
            if let Some(record) = record {
                let mut records = self.history_pending.records.lock().await;
                if records.len() < 5000 {
                    records.insert(id.into(), record);
                    self.checkpoint_history(&records);
                } else {
                    // Stop needs this lock: never write while holding it.
                    drop(records);
                    crate::history::log_error();
                }
            }
            if let Some(root) = &self.history_root {
                crate::care::review(root, printer, &mut estimate).await;
            }
            Ok(estimate)
        })
    }
    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let printer = self.inner.job_printer(id).await?;
            let epoch = self.barrier(&printer);
            let start = {
                let mut starts = self.starts.lock().await;
                if starts.len() >= 64 && !starts.contains_key(&printer) {
                    return Err(Error::Unavailable);
                }
                starts.entry(printer.clone()).or_default().clone()
            };
            // Keep the per-printer guard through backend Start and reconciliation.
            // A waiting Start must repeat every check against fresh status.
            let _start = start.lock().await;
            self.inner.check_action(&printer, "start")?;
            let job = self.inner.job(id).await?;
            if job.state != JobState::Ready {
                return Err(Error::Refused(
                    "This job is not ready to start. Check its status.".into(),
                ));
            }
            let printer = self.fresh(&job.printer).await?;
            let review = self
                .state
                .lock()
                .await
                .reviews
                .get(id)
                .cloned()
                .ok_or_else(|| {
                    Error::Refused(
                        "This job has no saved review. Prepare and review the job again.".into(),
                    )
                })?;
            if review.printer != job.printer
                || hash(&file_bytes(&review.path).await?) != review.hash
            {
                return Err(Error::Refused(
                    "Prepared file or printer changed. Prepare and review the job again.".into(),
                ));
            }
            if review.attempted {
                return Err(Error::Refused("Start was already attempted. Read status to reconcile it; Start will not be repeated.".into()));
            }
            // Check only jobs for which no Start was attempted. Never turn an uncertain
            // prior send into a not-sent refusal, even when feature files changed later.
            if !self.inner.waiting_jobs(&[id]).await?.contains_key(id) {
                return Err(Error::Refused("Start was already attempted. Read status to reconcile it; Start will not be repeated.".into()));
            }
            crate::slots::start::check(
                &review.slots,
                printer.slots.clone(),
                &file_bytes(&review.path).await?,
            )?;
            crate::projects::start::check(&review.project, id).await?;
            let mut state = self.state.lock().await;
            if state.observed.get(&job.printer)
                != Some(&(printer.job_id.clone(), printer.detail.clone()))
            {
                return Err(Error::Refused(
                    "The printer changed. Read fresh status before starting.".into(),
                ));
            }
            if printer.state != PrinterState::Idle {
                return Err(Error::Refused("The printer is busy or its readiness is unknown. Check printer status before starting.".into()));
            }
            if self.barrier(&job.printer) != epoch
                || epoch.1 != 0
                || state.stop_required.contains(&job.printer)
            {
                return Err(Error::Refused(
                    state
                        .bed_reasons
                        .get(&job.printer)
                        .cloned()
                        .unwrap_or_else(|| {
                            "Stop requires another bed check. Check the bed, then confirm it is clear."
                                .into()
                        }),
                ));
            }
            if !state.cleared.get(&job.printer).copied().unwrap_or(false)
                && !self
                    .inner
                    .bed_ready(&job.printer, printer.detail.as_deref())
            {
                return Err(Error::Refused(
                    "Bed clearance needs acknowledgement. Check the bed, then confirm it is clear."
                        .into(),
                ));
            }
            if state.reviews.get(id).is_none_or(|current| {
                current.printer != review.printer
                    || current.path != review.path
                    || current.hash != review.hash
            }) {
                return Err(Error::Refused(
                    "Prepared job changed. Prepare and review the job again.".into(),
                ));
            }
            if self.stops.lock().await.contains_key(id) {
                return Err(Error::Refused(
                    "Start was cancelled. Prepare a new job.".into(),
                ));
            }
            // A failed or uncertain start can still have moved the machine.
            let cleared = state.cleared.insert(job.printer.clone(), false);
            state.note_bed(&job.printer, None);
            let clearance = state.clearance.get(&job.printer).copied();
            if let Some(review) = state.reviews.get_mut(id) {
                review.attempted = true;
            }
            if let Err(error) = self.checkpoint(&state).await {
                // Nothing was sent, so this job may start once saving works again.
                if let Some(review) = state.reviews.get_mut(id) {
                    review.attempted = false;
                }
                return Err(error);
            }
            drop(state);
            if self.barrier(&job.printer) != epoch {
                // Nothing was sent: the job may start after the new bed check.
                let mut state = self.state.lock().await;
                if let Some(review) = state.reviews.get_mut(id) {
                    review.attempted = false;
                }
                let _ = self.checkpoint(&state).await;
                return Err(Error::Refused(
                    "Stop requires another bed check. Check the bed, then confirm it is clear."
                        .into(),
                ));
            }
            let time = crate::history::now();
            let result = self.inner.start(id).await;
            if result.is_ok() {
                if let Some(store) = &self.kept {
                    store.started(id);
                }
            }
            if matches!(&result, Err(Error::NotSent(_))) {
                let mut state = self.state.lock().await;
                if let Some(review) = state.reviews.get_mut(id) {
                    review.attempted = false;
                }
                // Never restore over a concurrent Stop, a new acknowledgement,
                // or a freshness check that expired the original acknowledgement.
                if self.barrier(&job.printer) == epoch
                    && state.clearance.get(&job.printer).copied() == clearance
                    && clearance.is_some_and(|(created, last)| {
                        let now = self.clock.now();
                        now.saturating_sub(created) < self.expiry
                            && now.saturating_sub(last) <= self.interval * 2
                    })
                    && state.observed.get(&job.printer)
                        == Some(&(printer.job_id.clone(), printer.detail.clone()))
                    && !state.stop_required.contains(&job.printer)
                {
                    if let Some(cleared) = cleared {
                        state.cleared.insert(job.printer.clone(), cleared);
                    } else {
                        state.cleared.remove(&job.printer);
                    }
                }
                // Without this save, a restart would call the unsent Start an attempted one.
                let _ = self.checkpoint(&state).await;
                return result;
            }
            // A refusal before the first command, such as a missing SD card, leaves the job
            // startable. Only the printer's own record of attempts can say so.
            if result.is_err() && self.inner.never_started(id).await.unwrap_or(false) {
                let mut state = self.state.lock().await;
                if let Some(review) = state.reviews.get_mut(id) {
                    review.attempted = false;
                }
                let _ = self.checkpoint(&state).await;
            }
            if let Ok(mut records) = self.history_pending.records.try_lock() {
                if let Some(record) = records.get_mut(id) {
                    record.started_at = Some(time);
                    crate::access::audit::mark(record);
                    self.checkpoint_history(&records);
                }
            } else {
                self.queue_history(HistoryTask::Started(id.into(), time));
            }

            if self.stops.lock().await.contains_key(id) || self.barrier(&job.printer) != epoch {
                // Backends reconcile uncertain starts and verify the live job before cancelling.
                if let Ok(job) = self.inner.job(id).await {
                    if job.state == JobState::Cancelled {
                        self.record_job_best_effort(&job);
                        return Ok(self.reviewed(job));
                    }
                }
                let job = self.inner.cancel(id).await?;
                self.record_job_best_effort(&job);
                return Ok(self.reviewed(job));
            }
            if let Ok(job) = &result {
                self.record_job_best_effort(job);
            }
            result.map(|job| self.reviewed(job))
        })
    }
    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let printer = self.inner.job_printer(id).await?;
            self.inner.check_action(&printer, "cancel")?;
            {
                let mut stops = self.stops.lock().await;
                if stops.len() >= 5000 && !stops.contains_key(id) {
                    return Err(Error::Unavailable);
                }
                let count = stops.entry(id.into()).or_default();
                *count = count.checked_add(1).ok_or(Error::Unavailable)?;
            }
            // Other Starts on this printer wait while the Cancel is out.
            let pending = self.block_printer(&printer);
            let before = match crate::stop_deadline::before_send(self.inner.job(id)).await {
                Ok(job) => job,
                Err(error) => {
                    self.withdraw_cancel(id).await;
                    // Nothing has been sent yet, so a failed read is a refusal to send.
                    return Err(crate::printers::unsent_read(error));
                }
            };
            if before.state == JobState::Cancelled {
                self.record_job_best_effort(&before);
                return Ok(self.reviewed(before));
            }
            // Sent before any state lock, which a Start can hold while saving.
            let result = self.inner.cancel(id).await;
            if result
                .as_ref()
                .err()
                .is_some_and(|error| matches!(error, Error::NotSent(_)))
            {
                self.withdraw_cancel(id).await;
                return result;
            }
            // A job that never left Ready did not touch the bed, so its
            // Cancel keeps the bed check for the printer's other jobs.
            if before.state != JobState::Ready {
                let mut state = self.state.lock().await;
                state.stop_required.insert(before.printer.clone());
                state.bed_reasons.insert(
                    before.printer.clone(),
                    "A started job was cancelled. Check the bed, then confirm it is clear.".into(),
                );
                state.cleared.insert(before.printer, false);
            }
            drop(pending);
            let job = result?;
            self.record_job_best_effort(&job);
            Ok(self.reviewed(job))
        })
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            self.inner.check_action(printer, "stop")?;
            let pending = self.block_printer(printer);
            let requested_at = crate::history::now();
            let stopping = self.mark_stopping(printer);
            let result = self.inner.stop(printer, identity, name, path).await;
            if result
                .as_ref()
                .err()
                .is_some_and(|error| matches!(error, Error::NotSent(_)))
            {
                return result;
            }
            if result.is_ok() {
                if let Some(path) = self.stop_receipt_path(printer) {
                    let receipt = StopReceipt {
                        name: name.into(),
                        sent_at: crate::history::now(),
                        requested_at: Some(requested_at),
                    };
                    if let Ok(bytes) = serde_json::to_vec(&receipt) {
                        // Best effort, after Stop went out. Awaited so a command-line
                        // process does not exit first, but never for long.
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_millis(500),
                            write_state(&path, &bytes),
                        )
                        .await;
                    }
                }
            }
            {
                let mut state = self.state.lock().await;
                state.stop_required.insert(printer.into());
                state.bed_reasons.insert(
                    printer.into(),
                    "Stop was sent. Check the bed, then confirm it is clear.".into(),
                );
                state.cleared.insert(printer.into(), false);
            }
            drop(pending);
            // Persistence errors cannot prevent sending Stop.
            self.state
                .lock()
                .await
                .cleared
                .insert(printer.into(), false);
            let ids = {
                let mut records = self.history_pending.records.lock().await;
                let mut ids = Vec::new();
                let mut changed = false;
                for record in records
                    .values_mut()
                    .filter(|record| record.printer == printer && record.started_at.is_some())
                {
                    if result.is_ok() {
                        record.outcome = "stopped".into();
                        changed = true;
                    }
                    if let Some(id) = &record.job_id {
                        ids.push(id.clone());
                    }
                }
                if changed {
                    self.checkpoint_history(&records);
                }
                ids
            };
            drop(stopping);
            self.queue_history(HistoryTask::Stop(ids, result.is_ok()));
            let mut sent = result?;
            // Read status only after the stop has been sent, so the reply carries the
            // printer's state and its bed-check requirement. A Stop that reached the
            // printer is never reported as failed because that read failed.
            match self.printer(printer).await {
                Ok(read) => Ok(read),
                Err(_) => {
                    sent.needs_clearing = Some(true);
                    sent.needs_clearing_reason =
                        Some("Stop was sent. Check the bed, then confirm it is clear.".into());
                    Ok(sent)
                }
            }
        })
    }
    fn pause<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(crate::stop_deadline::control(async move {
            self.inner.check_action(printer, "pause")?;
            // Nothing has been sent yet, so a failed read is a refusal to send.
            let p = self
                .fresh(printer)
                .await
                .map_err(crate::printers::unsent_read)?;
            if p.state != PrinterState::Printing {
                return Err(Error::NotSent(
                    "Printer is not printing. Read fresh status.".into(),
                ));
            }
            Ok(self.reviewed(self.inner.pause(printer).await?))
        }))
    }
    fn resume<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(crate::stop_deadline::control(async move {
            self.inner.check_action(printer, "resume")?;
            // Nothing has been sent yet, so a failed read is a refusal to send.
            let p = self
                .fresh(printer)
                .await
                .map_err(crate::printers::unsent_read)?;
            if p.state != PrinterState::Paused
                || p.detail.as_deref().is_some_and(|s| {
                    !matches!(
                        s.split("; ").next(),
                        Some("PAUSED" | "PAUSE" | "Paused" | "paused")
                    )
                })
            {
                return Err(Error::NotSent("Printer readiness is unknown or attention is required. Read fresh status before resuming.".into()));
            }
            Ok(self.reviewed(self.inner.resume(printer).await?))
        }))
    }
    fn job_summaries<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, JobSummary>> {
        self.inner.job_summaries(ids)
    }
    fn waiting_jobs<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, Job>> {
        Box::pin(async move {
            let mut jobs = self.inner.waiting_jobs(ids).await?;
            jobs.retain(|id, _| !self.known_attempted(id));
            for job in jobs.values_mut() {
                self.spool_notes(job);
                self.review_cost(job);

                self.add_repeat_note(job);
            }
            Ok(jobs)
        })
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> Reply<'a, String> {
        self.inner.job_printer(id)
    }
    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let mut job = self.inner.job(id).await?;
            self.spool_notes(&mut job);
            self.review_cost(&mut job);
            if matches!(job.state, JobState::Printing | JobState::Paused)
                && self.stops.lock().await.contains_key(id)
            {
                let job = self.inner.cancel(id).await?;
                self.record_job_best_effort(&job);
                return Ok(self.reviewed(job));
            }
            self.add_repeat_note(&mut job);
            self.record_job_best_effort(&job);
            Ok(job)
        })
    }
    fn copy_job<'a>(&'a self, id: &'a str, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            let review = self.state.lock().await.reviews.get(id).cloned();
            let review = review.ok_or_else(|| {
                Error::Refused(
                    "This job has no saved review. Prepare and review the job again.".into(),
                )
            })?;
            self.inner.copy_job(id, ids).await?;
            if let Some(store) = &self.kept {
                store.copy_recipes(id, ids).await;
            }
            {
                let mut state = self.state.lock().await;
                for id in ids {
                    state.reviews.insert(id.clone(), review.clone());
                }
            }
            if self.history_root.is_none() {
                return Ok(());
            }
            let mut names = Vec::new();
            for id in ids {
                names.push(self.inner.history_file(id).await.ok().flatten());
            }
            let mut records = self.history_pending.records.lock().await;
            // As in preparation, missing history never holds up a print.
            let source = records.get(id).cloned();
            match source {
                Some(source) if records.len().saturating_add(ids.len()) <= 5000 => {
                    for (id, name) in ids.iter().zip(names) {
                        let mut record = source.clone();
                        record.job_id = Some(id.clone());
                        if let Some((name, size)) = name {
                            record.file_name = Some(crate::history::label(&name));
                            record.file_size = Some(size);
                        }
                        records.insert(id.clone(), record);
                    }
                    self.checkpoint_history(&records);
                }
                _ => crate::history::log_error(),
            }
            Ok(())
        })
    }
    fn drop_copies<'a>(&'a self, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            let result = self.inner.drop_copies(ids).await;
            {
                let mut records = self.history_pending.records.lock().await;
                let before = records.len();
                for id in ids {
                    records.remove(id);
                }
                if records.len() != before {
                    self.checkpoint_history(&records);
                }
            }
            let mut state = self.state.lock().await;
            for id in ids {
                state.reviews.remove(id);
            }
            result
        })
    }
    fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            let job = self.inner.job(id).await.ok();
            self.inner.forget(id).await?;
            if let Some(job) = job.filter(|job| {
                matches!(
                    job.state,
                    JobState::Done | JobState::Cancelled | JobState::Failed | JobState::Ended
                )
            }) {
                self.record_job_best_effort(&job);
            } else {
                let mut records = self.history_pending.records.lock().await;
                if records.remove(id).is_some() {
                    self.checkpoint_history(&records);
                }
            }
            self.state.lock().await.reviews.remove(id);
            self.stops.lock().await.remove(id);
            Ok(())
        })
    }
}

/// A restored print's Start time, and when this run first looked for it.
type Awaiting = (String, std::time::Duration);

// A print loaded at a restart stays pending this long after its Start while it cannot be read.
const UNRESOLVED_DAYS: i64 = 7;
// An older one still waits this long in each run, as a computer often starts before its network.
const UNRESOLVED_GRACE: std::time::Duration = std::time::Duration::from_secs(600);

/// A job the backend no longer knows. Its history record already holds the rest.
fn ended_job(id: &str, state: JobState) -> Job {
    Job {
        id: id.into(),
        printer: String::new(),
        name: String::new(),
        state,
        estimate: Estimate::default(),
        progress: None,
        seconds_left: None,
        detail: None,
    }
}

// Reconcile archived cancellations too: another process may have polled before
// the successful Stop could save its receipt. The request time excludes older
// executions of the same file. Old receipts remain valid for pending records.
pub(crate) async fn reconcile_stop_receipts(root: &Path, records: &mut [crate::history::Record]) {
    let mut receipts = HashMap::new();
    let work = async {
        for record in records.iter_mut().filter(|r| r.outcome == "cancelled") {
            if !receipts.contains_key(&record.printer) {
                let path = root.join(format!("stop-{}.json", hash(record.printer.as_bytes())));
                let receipt = match read_state(&path).await {
                    Ok(bytes) => serde_json::from_slice::<StopReceipt>(&bytes).ok(),
                    Err(_) => None,
                };
                receipts.insert(record.printer.clone(), receipt);
            }
            let Some(Some(receipt)) = receipts.get(&record.printer) else {
                continue;
            };
            let times = receipt
                .requested_at
                .as_deref()
                .and_then(|t| crate::history::parse_time(t).ok())
                .zip(crate::history::parse_time(&record.ended_at).ok())
                .zip(
                    record
                        .started_at
                        .as_deref()
                        .and_then(|t| crate::history::parse_time(t).ok()),
                )
                .zip(crate::history::parse_time(&receipt.sent_at).ok());
            if record.file_name.as_deref() == Some(receipt.name.as_str())
                && times.is_some_and(|(((request, end), start), sent)| {
                    start <= request && request <= end && end <= sent
                })
            {
                record.outcome = "stopped".into();
            }
        }
    };
    // Damaged or stalled receipt storage must not prevent a history read.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), work).await;
}

fn receipt_matches(bytes: &[u8], name: Option<&str>, started_at: Option<&str>) -> bool {
    if bytes.len() > 16 << 20 {
        return false;
    }
    let Ok(receipt) = serde_json::from_slice::<StopReceipt>(bytes) else {
        return false;
    };
    let Some(start) = started_at.and_then(|s| crate::history::parse_time(s).ok()) else {
        return false;
    };
    let Ok(sent) = crate::history::parse_time(&receipt.sent_at) else {
        return false;
    };
    name == Some(receipt.name.as_str()) && sent >= start
}

#[doc(hidden)]
pub fn fuzz_stop_receipt(bytes: &[u8]) {
    let _ = receipt_matches(bytes, Some("part.gcode"), Some("2026-12-01T00:00:00Z"));
}

fn parse_safety(bytes: &[u8]) -> Result<State, String> {
    if bytes.len() > 16 << 20 {
        return Err(
            "Cannot read safety.json. Check the private data folder and restore a valid backup."
                .into(),
        );
    }
    let state: State = serde_json::from_slice(bytes).map_err(|_| {
        "Cannot read safety.json. Check the private data folder and restore a valid backup."
    })?;
    if state.reviews.len() > 5000
        || state.observed.len() > 64
        || state.job_names.len() > 64
        || state.terminal_seen.len() > 64
    {
        return Err(
            "Safety state in safety.json exceeds its limits. Check the private data folder.".into(),
        );
    }
    Ok(state)
}
#[doc(hidden)]
pub fn fuzz_safety(bytes: &[u8]) {
    let _ = parse_safety(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Semaphore;
    use tokio::time::timeout;

    #[test]
    fn parse_safety_byte_and_collection_boundaries() {
        let mut bytes = serde_json::to_vec(&State::default()).unwrap();
        bytes.resize(16 << 20, b' ');
        assert!(parse_safety(&bytes).is_ok());
        bytes.push(b' ');
        assert_eq!(
            parse_safety(&bytes).err().unwrap(),
            "Cannot read safety.json. Check the private data folder and restore a valid backup."
        );
        for (field, limit, value) in [
            (
                "reviews",
                5000,
                serde_json::json!({"printer":"one","path":"x","hash":"h"}),
            ),
            ("observed", 64, serde_json::json!([null, null])),
            ("job_names", 64, serde_json::Value::Null),
            ("terminal_seen", 64, serde_json::json!(false)),
        ] {
            for count in [limit, limit + 1] {
                let mut state = serde_json::to_value(State::default()).unwrap();
                state[field] = serde_json::Value::Object(
                    (0..count).map(|n| (n.to_string(), value.clone())).collect(),
                );
                let result = parse_safety(&serde_json::to_vec(&state).unwrap());
                if count == limit {
                    assert!(result.is_ok(), "{field}");
                } else {
                    assert_eq!(result.err().unwrap(),
                    "Safety state in safety.json exceeds its limits. Check the private data folder.");
                }
            }
        }
    }

    #[tokio::test]
    async fn history_pending_uses_custom_store_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let safety =
            Safety::new(Arc::new(BlockingStart::new())).with_history(dir.path().join("history"));
        assert_eq!(
            safety
                .clone()
                .with_store(dir.path().join("custom.json"))
                .history_pending_path(),
            Some(dir.path().join("custom.history-pending.json"))
        );
        assert_eq!(
            safety
                .with_store(dir.path().join("safety.json"))
                .history_pending_path(),
            Some(dir.path().join("history/history-pending.json"))
        );
    }

    struct FixedClock(Duration);
    impl crate::simulated::Clock for FixedClock {
        fn now(&self) -> Duration {
            self.0
        }
    }

    #[tokio::test]
    async fn observe_identity_changes_and_poll_gap_boundary() {
        let backend = Arc::new(BlockingStart::new());
        let safety = Safety::new(backend.clone()).timing(
            Arc::new(FixedClock(Duration::from_secs(10))),
            Duration::from_secs(5),
            Duration::from_secs(900),
        );
        for case in 0..4 {
            let mut printer = backend.printer("one").await.unwrap();
            let mut state = State::default();
            state.cleared.insert("one".into(), true);
            state.clearance.insert(
                "one".into(),
                (
                    Duration::ZERO,
                    if case == 3 {
                        Duration::ZERO
                    } else {
                        Duration::from_secs(1)
                    },
                ),
            );
            state.observed.insert("one".into(), (None, None));
            state.job_names.insert("one".into(), None);
            if case == 0 {
                printer.detail = Some("changed".into());
            }
            if case == 1 {
                printer.job_name = Some("changed".into());
            }
            safety.observe(&mut state, std::slice::from_mut(&mut printer));
            assert_eq!(state.cleared.get("one"), Some(&(case >= 2)));
            assert!(state.reviews.is_empty());
        }
        let safety = safety.timing(
            Arc::new(FixedClock(Duration::from_secs(11))),
            Duration::from_secs(5),
            Duration::from_secs(900),
        );
        let mut state = State::default();
        state.cleared.insert("one".into(), true);
        state
            .clearance
            .insert("one".into(), (Duration::ZERO, Duration::ZERO));
        safety.observe(
            &mut state,
            std::slice::from_mut(&mut backend.printer("one").await.unwrap()),
        );
        assert_eq!(state.cleared.get("one"), Some(&false));
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
    }

    async fn assert_bed_check_refusal(safety: &Safety, backend: &BlockingStart, id: &str) {
        let calls = backend.calls.load(Ordering::SeqCst);
        let expected = match safety.printer("one").await.unwrap().needs_clearing_reason {
            Some(reason) => reason,
            None => "Bed clearance needs acknowledgement. Check the bed, then confirm it is clear."
                .into(),
        };
        assert!(
            matches!(safety.start(id).await, Err(Error::Refused(message)) if message == expected)
        );
        assert_eq!(backend.calls.load(Ordering::SeqCst), calls);
        assert_eq!(backend.job(id).await.unwrap().state, JobState::Ready);
    }

    #[tokio::test]
    async fn start_checks_nanosecond_clearance_boundaries() {
        for expiry in [false, true] {
            let limit = Duration::from_secs(if expiry { 900 } else { 10 });
            for offset in [-1_i32, 0, 1] {
                let (_dir, safety, backend) = prepared(&["one"]).await;
                backend.manual_bed_check.store(true, Ordering::SeqCst);
                let mut safety = safety.timing(
                    Arc::new(FixedClock(Duration::ZERO)),
                    Duration::from_secs(5),
                    Duration::from_secs(900),
                );
                safety.clear("one").await.unwrap();
                // Regular observations keep the polling gap independent of expiry.
                if expiry {
                    for seconds in (5..900).step_by(5) {
                        safety.clock = Arc::new(FixedClock(Duration::from_secs(seconds)));
                        assert_eq!(
                            safety.printer("one").await.unwrap().needs_clearing,
                            Some(false)
                        );
                    }
                }
                let now = match offset {
                    -1 => limit - Duration::from_nanos(1),
                    0 => limit,
                    _ => limit + Duration::from_nanos(1),
                };
                safety.clock = Arc::new(FixedClock(now));
                let expired = offset > 0 || (expiry && offset == 0);
                if expired {
                    assert_bed_check_refusal(&safety, &backend, "job0").await;
                } else {
                    backend.release.add_permits(1);
                    assert_eq!(
                        safety.start("job0").await.unwrap().state,
                        JobState::Printing
                    );
                    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
                }
            }
        }
    }

    #[tokio::test]
    async fn start_requires_new_bed_check_after_restart_end_stop_and_offline() {
        for event in ["restart", "end", "stop", "offline"] {
            let (dir, safety, backend) = prepared(&["one", "one"]).await;
            backend.manual_bed_check.store(true, Ordering::SeqCst);
            let mut safety = safety.timing(
                Arc::new(FixedClock(Duration::ZERO)),
                Duration::from_secs(5),
                Duration::from_secs(900),
            );
            safety.clear("one").await.unwrap();
            assert_eq!(
                safety.printer("one").await.unwrap().needs_clearing,
                Some(false)
            );
            match event {
                "restart" => {
                    let store = dir.path().join("safety.json");
                    safety.save(&store).await.unwrap();
                    let restarted = Safety::new(backend.clone()).timing(
                        Arc::new(FixedClock(Duration::from_nanos(1))),
                        Duration::from_secs(5),
                        Duration::from_secs(900),
                    );
                    restarted.restore(&store).await.unwrap();
                    safety = restarted;
                }
                "end" => {
                    backend.release.add_permits(1);
                    safety.start("job0").await.unwrap();
                    backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Done;
                }
                "stop" => {
                    safety.stop("one", "", "", None).await.unwrap();
                }
                _ => {
                    backend.fail_status.store(true, Ordering::SeqCst);
                    assert!(matches!(
                        safety.printer("one").await,
                        Err(Error::Unavailable)
                    ));
                    backend.fail_status.store(false, Ordering::SeqCst);
                }
            }
            assert_bed_check_refusal(&safety, &backend, "job1").await;
            // A fresh acknowledgement permits Start again; no configuration is tightened.
            safety.clear("one").await.unwrap();
            backend.release.add_permits(1);
            assert_eq!(
                safety.start("job1").await.unwrap().state,
                JobState::Printing
            );
        }
    }

    #[tokio::test]
    async fn bed_check_reasons_survive_sensors_and_clear_after_acknowledgement() {
        for (event, expected) in [
            (
                "stop",
                "Stop was sent. Check the bed, then confirm it is clear.",
            ),
            (
                "cancel",
                "A started job was cancelled. Check the bed, then confirm it is clear.",
            ),
            (
                "restart",
                "The service restarted. Check the bed, then confirm it is clear.",
            ),
        ] {
            let (dir, mut safety, backend) = prepared(&["one", "one"]).await;
            assert!(backend.bed_ready("one", None));
            safety.clear("one").await.unwrap();
            match event {
                "stop" => {
                    safety.stop("one", "", "", None).await.unwrap();
                }
                "cancel" => {
                    backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
                    safety.cancel("job0").await.unwrap();
                }
                _ => {
                    let path = dir.path().join("safety.json");
                    safety.save(&path).await.unwrap();
                    safety = Safety::new(backend.clone());
                    safety.restore(&path).await.unwrap();
                }
            }
            let printer = safety.printer("one").await.unwrap();
            assert_eq!(printer.needs_clearing, Some(true), "{event}");
            let json = serde_json::to_value(&printer).unwrap();
            assert_eq!(json["needs_clearing_reason"], expected, "{event}");
            assert!(
                matches!(safety.start("job1").await, Err(Error::Refused(message)) if message == expected)
            );
            assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
            safety.clear("one").await.unwrap();
            let printer = safety.printer("one").await.unwrap();
            assert_eq!(printer.needs_clearing, Some(false));
            assert!(serde_json::to_value(printer)
                .unwrap()
                .get("needs_clearing_reason")
                .is_none());
        }
    }

    #[tokio::test]
    async fn cancel_ready_preserves_clearance_but_printing_withdraws_it() {
        for job_state in [JobState::Ready, JobState::Printing] {
            let (_dir, safety, backend) = prepared(&["one"]).await;
            safety.state.lock().await.cleared.insert("one".into(), true);
            backend.jobs.lock().await.get_mut("job0").unwrap().state = job_state;
            assert_eq!(
                safety.cancel("job0").await.unwrap().state,
                JobState::Cancelled
            );
            assert_eq!(
                safety.state.lock().await.cleared.get("one"),
                Some(&(job_state == JobState::Ready))
            );
            assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn fleet_status_allows_more_than_half_a_poll_interval() {
        let backend = Arc::new(BlockingStart::new());
        let safety = Safety::new(backend.clone());
        let guard = backend.jobs.lock().await;
        let read = tokio::spawn(async move { safety.printers().await });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(3)).await;
        drop(guard);
        assert_eq!(read.await.unwrap().unwrap().len(), 2);
    }

    fn logged(safety: &Safety) -> Vec<String> {
        safety
            .history_log
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[tokio::test]
    async fn history_that_cannot_be_written_logs_once_until_it_recovers() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        // A file where the history folder belongs makes every write fail.
        let root = dir.path().join("history");
        tokio::fs::write(&root, b"not a folder").await.unwrap();
        let safety = safety.with_history(root.clone());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", true));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Done;
        for _ in 0..20 {
            assert!(safety.poll_history(false).await.is_err());
        }
        let lines = logged(&safety);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("Cannot write print history for one: "));
        tokio::fs::remove_file(&root).await.unwrap();
        tokio::fs::create_dir(&root).await.unwrap();
        safety.poll_history(false).await.unwrap();
        let lines = logged(&safety);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].starts_with("Print history is written again for one, after "));
    }

    #[tokio::test]
    async fn a_retried_stop_history_read_logs_once_until_the_job_answers() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", true));
        let mut job = backend.jobs.lock().await.remove("job0").unwrap();
        safety.queue_history(HistoryTask::Stop(vec!["job0".into()], false));
        safety.flush_history().await;
        for _ in 0..5 {
            safety.poll_history(false).await.unwrap();
            safety.flush_history().await;
        }
        let lines = logged(&safety);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("Cannot read job job0 on one for print history: "));
        job.state = JobState::Done;
        backend.jobs.lock().await.insert("job0".into(), job);
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        let lines = logged(&safety);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].starts_with("Print history can read job job0"));
    }

    fn pending_record(printer: &str, id: &str, started: bool) -> crate::history::Record {
        crate::history::Record {
            statistics: Default::default(),
            progress: None,
            cost: None,
            who: None,
            printer: printer.into(),
            printer_kind: "simulated".into(),
            job_id: Some(id.into()),
            job_name: None,
            file_name: None,
            file_size: None,
            source: None,
            outcome: String::new(),
            started_at: started.then(|| "2026-01-01T00:00:00Z".into()),
            ended_at: String::new(),
            duration_seconds: None,
            estimate: None,
        }
    }

    async fn separate_process_stop(hold: usize, expected: &str) {
        let (dir, service, backend) = prepared(&["one"]).await;
        let service = service.with_history(dir.path().into());
        let cli = Safety::new(backend.clone()).with_history(dir.path().into());
        let mut record = pending_record("one", "job0", true);
        record.file_name = Some("part.gcode".into());
        service
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), record);
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        backend.hold_stop.store(hold, Ordering::SeqCst);
        let stop = tokio::spawn(async move { cli.stop("one", "", "part.gcode", None).await });
        timeout(Duration::from_secs(60), backend.stop_entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        service.poll_history(false).await.unwrap();
        let before = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].outcome, "cancelled");
        backend.stop_release.add_permits(1);
        assert_eq!(stop.await.unwrap().is_ok(), hold == 1);
        service.poll_history(false).await.unwrap();
        service.flush_history().await;
        crate::history::tests::assert_outcome_exports(dir.path(), expected, 1).await;
        if hold == 1 {
            tokio::fs::write(service.stop_receipt_path("one").unwrap(), b"damaged")
                .await
                .unwrap();
            crate::history::tests::assert_outcome_exports(dir.path(), expected, 1).await;
        }
        // Receipt reconciliation corrects the journal without appending a second record.
        let journal = tokio::fs::read_to_string(dir.path().join("history.jsonl"))
            .await
            .unwrap();
        assert_eq!(journal.lines().count(), 1);
    }

    #[tokio::test]
    async fn cli_stop_after_service_archives_cancellation_is_stopped_once() {
        separate_process_stop(1, "stopped").await;
    }

    #[tokio::test]
    async fn uncertain_cli_stop_after_service_archives_remains_cancelled_once() {
        separate_process_stop(2, "cancelled").await;
    }

    #[tokio::test]
    async fn unsent_cli_stop_after_service_archives_remains_cancelled_once() {
        separate_process_stop(3, "cancelled").await;
    }

    #[tokio::test]
    async fn archived_cancellation_ignores_old_damaged_and_other_execution_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let safety = Safety::new(Arc::new(BlockingStart::new())).with_history(dir.path().into());
        let path = safety.stop_receipt_path("one").unwrap();
        let mut record = pending_record("one", "job0", true);
        record.file_name = Some("part.gcode".into());
        record.outcome = "cancelled".into();
        record.ended_at = "2026-01-02T00:00:00Z".into();
        for bytes in [
            br#"{}"#.as_slice(),
            br#"{"name":"part.gcode","sent_at":"2026-01-03T00:00:00Z"}"#.as_slice(),
            br#"{"name":"part.gcode","requested_at":"2026-01-03T00:00:00Z","sent_at":"2026-01-04T00:00:00Z"}"#.as_slice(),
            br#"{"name":"other.gcode","requested_at":"2026-01-01T12:00:00Z","sent_at":"2026-01-03T00:00:00Z"}"#.as_slice(),
        ] {
            tokio::fs::write(&path, bytes).await.unwrap();
            let mut records = vec![record.clone()];
            reconcile_stop_receipts(dir.path(), &mut records).await;
            assert_eq!(records[0].outcome, "cancelled");
        }
    }

    #[tokio::test]
    async fn separate_stop_receipt_matches_only_the_current_file_execution() {
        let (dir, safety, _) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        let path = safety.stop_receipt_path("one").unwrap();
        let mut record = pending_record("one", "selected", true);
        record.file_name = Some("synthetic.gcode".into());
        let receipt = StopReceipt {
            requested_at: None,
            name: "synthetic.gcode".into(),
            sent_at: "2026-01-02T00:00:00Z".into(),
        };
        write_state(&path, &serde_json::to_vec(&receipt).unwrap())
            .await
            .unwrap();
        assert!(safety.stopped_elsewhere(&record).await);
        record.file_name = Some("replacement.gcode".into());
        assert!(!safety.stopped_elsewhere(&record).await);
        record.file_name = Some(receipt.name);
        record.started_at = Some("2026-01-03T00:00:00Z".into());
        assert!(!safety.stopped_elsewhere(&record).await);
        write_state(&path, b"{damaged").await.unwrap();
        assert!(!safety.stopped_elsewhere(&record).await);
    }

    #[tokio::test]
    async fn history_backward_hour_omits_negative_duration() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        let mut pending = pending_record("one", "job0", true);
        // History uses wall timestamps, independently of the injected backend clock.
        // A start one hour in the future represents a clock that rolled back.
        let now = crate::history::parse_time(&crate::history::now()).unwrap();
        pending.started_at = Some(
            (now + time::Duration::hours(1))
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending);
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Done;
        safety.poll_history(false).await.unwrap();
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, "done");
        assert_eq!(records[0].duration_seconds, None);
        assert!(
            crate::history::parse_time(records[0].started_at.as_deref().unwrap()).unwrap()
                > crate::history::parse_time(&records[0].ended_at).unwrap()
        );
    }

    #[tokio::test]
    async fn history_best_effort_and_monitor_write_terminal_outcomes() {
        for monitor in [false, true] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let root = dir.path().join("history");
            tokio::fs::create_dir(&root).await.unwrap();
            let mut safety = safety.with_history(root.clone());
            safety.interval = Duration::from_millis(5);
            let safety = Arc::new(safety);
            safety
                .history_pending
                .records
                .lock()
                .await
                .insert("job0".into(), pending_record("one", "job0", true));
            backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Done;
            if monitor {
                safety.monitor();
            } else {
                safety.poll_history_best_effort(false).await;
            }
            // Slow Windows runners need more than a few seconds; the loop ends at the first record.
            timeout(Duration::from_secs(30), async {
                loop {
                    safety.flush_history().await;
                    let records = crate::history::query(&root, &crate::history::Filter::default())
                        .await
                        .unwrap();
                    if !records.is_empty() {
                        assert_eq!(records.len(), 1);
                        assert_eq!(records[0].outcome, "done");
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert!(safety.history_pending.records.lock().await.is_empty());
            assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn history_poll_deadline_is_in_the_future() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let root = dir.path().join("history");
        tokio::fs::create_dir(&root).await.unwrap();
        let safety = safety.with_history(root.clone());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", true));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Done;
        backend.delayed_job.store(true, Ordering::SeqCst);
        safety.poll_history(false).await.unwrap();
        assert!(safety.history_pending.records.lock().await.is_empty());
        let records = crate::history::query(&root, &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, "done");
        safety.flush_history().await;
    }

    #[tokio::test]
    async fn refused_stop_does_not_mark_history_stopped() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("selected".into(), pending_record("one", "selected", true));
        backend.fail_status.store(true, Ordering::SeqCst);
        assert!(safety.stop("one", "", "", None).await.is_err());
        assert_eq!(
            safety.history_pending.records.lock().await["selected"].outcome,
            ""
        );
    }

    #[tokio::test]
    async fn expired_snapshot_does_not_remove_a_newly_started_record() {
        let (dir, safety, _backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        let snapshot = pending_record("one", "missing", false);
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("missing".into(), pending_record("one", "missing", true));
        safety
            .poll_history_records(false, vec![snapshot])
            .await
            .unwrap();
        assert!(safety
            .history_pending
            .records
            .lock()
            .await
            .contains_key("missing"));
        safety.flush_history().await;
    }

    #[tokio::test]
    async fn stopped_job_expiring_before_poll_is_archived_once() {
        let (dir, safety, _backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        let mut record = pending_record("one", "missing", true);
        record.outcome = "stopped".into();
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("missing".into(), record);
        safety.poll_history(false).await.unwrap();
        safety.poll_history(true).await.unwrap();
        safety.flush_history().await;
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, "stopped");
        crate::history::tests::assert_outcome_exports(dir.path(), "stopped", 1).await;
    }

    #[tokio::test]
    async fn stopped_job_gone_from_the_printer_is_archived_by_an_ordinary_poll() {
        let (dir, safety, _backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        let mut record = pending_record("one", "missing", true);
        record.outcome = "stopped".into();
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("missing".into(), record);
        // No restart: only the recorded Stop says how the job ended.
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        crate::history::tests::assert_outcome_exports(dir.path(), "stopped", 1).await;
    }

    #[tokio::test]
    async fn sent_stop_cancelled_job_exports_as_stopped_once() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", true));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        safety.stop("one", "", "", None).await.unwrap();
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Cancelled;
        safety.flush_history().await;
        for _ in 0..2 {
            safety.poll_history(false).await.unwrap();
            safety.flush_history().await;
        }
        crate::history::tests::assert_outcome_exports(dir.path(), "stopped", 1).await;
    }

    // The printer reports the job ended while its Stop is still waiting for the reply.
    async fn poll_during_stop(hold: usize, expected: &str) {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", true));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        backend.hold_stop.store(hold, Ordering::SeqCst);
        let stop = tokio::spawn({
            let safety = safety.clone();
            async move { safety.stop("one", "", "", None).await }
        });
        timeout(Duration::from_secs(30), backend.stop_entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        safety.poll_history(false).await.unwrap();
        assert!(
            crate::history::query(dir.path(), &crate::history::Filter::default())
                .await
                .unwrap()
                .is_empty()
        );
        backend.stop_release.add_permits(1);
        assert_eq!(stop.await.unwrap().is_ok(), hold == 1);
        assert!(!safety.stop_in_flight("one"));
        safety.flush_history().await;
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].outcome, expected);
    }

    #[tokio::test]
    async fn job_ending_before_its_stop_returns_is_recorded_as_stopped_once() {
        poll_during_stop(1, "stopped").await;
    }

    #[tokio::test]
    async fn job_ending_during_an_uncertain_stop_is_recorded_as_cancelled_once() {
        poll_during_stop(2, "cancelled").await;
    }

    #[tokio::test]
    async fn abandoned_and_overlapping_stops_leave_flight() {
        let (_dir, safety, _backend) = prepared(&["one"]).await;
        let first = safety.mark_stopping("one");
        let second = safety.mark_stopping("one");
        assert!(!safety.stop_in_flight("two"));
        drop(first);
        assert!(safety.stop_in_flight("one"));
        drop(second);
        assert!(!safety.stop_in_flight("one"));
    }

    #[tokio::test]
    async fn stop_only_marks_started_jobs_on_the_selected_printer() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        {
            let mut records = safety.history_pending.records.lock().await;
            for (id, printer, started) in [
                ("selected", "one", true),
                ("unstarted", "one", false),
                ("other", "two", true),
            ] {
                records.insert(id.into(), pending_record(printer, id, started));
            }
        }
        safety.stop("one", "", "", None).await.unwrap();
        let records = safety.history_pending.records.lock().await;
        assert_eq!(records["selected"].outcome, "stopped");
        assert_eq!(records["unstarted"].outcome, "");
        assert_eq!(records["other"].outcome, "");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn changed_review_during_file_read_refuses_without_consuming_or_saving() {
        // One thread serves all file access, so the test can hold it back.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(changed_review_during_file_read());
    }
    async fn changed_review_during_file_read() {
        for field in ["printer", "path", "hash"] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let store = dir.path().join("saved.json");
            let safety = safety.with_store(store.clone());
            safety.state.lock().await.cleared.insert("one".into(), true);
            safety
                .state
                .lock()
                .await
                .clearance
                .insert("one".into(), (Duration::ZERO, Duration::ZERO));
            safety.save(&store).await.unwrap();
            let saved = tokio::fs::read(&store).await.unwrap();
            // Uncontended backend/state locks complete immediately. The first
            // pending point is the asynchronous reviewed-file open, after the
            // review snapshot and before the final review comparison. The open
            // waits for the file thread, so a busy machine cannot let Start run on.
            let (release, held) = std::sync::mpsc::channel::<()>();
            let hold = tokio::task::spawn_blocking(move || held.recv());
            backend.release.add_permits(1);
            let mut start = Box::pin(safety.start("job0"));
            assert!(std::future::poll_fn(|cx| {
                std::task::Poll::Ready(std::future::Future::poll(start.as_mut(), cx))
            })
            .await
            .is_pending());
            {
                let mut state = safety.state.lock().await;
                let review = state.reviews.get_mut("job0").unwrap();
                match field {
                    "printer" => review.printer = "two".into(),
                    "path" => review.path = dir.path().join("different"),
                    _ => review.hash = "different".into(),
                }
            }
            release.send(()).unwrap();
            hold.await.unwrap().unwrap();
            assert!(matches!(start.await, Err(Error::Refused(message))
                if message == "Prepared job changed. Prepare and review the job again."));
            assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
            assert_eq!(safety.state.lock().await.cleared.get("one"), Some(&true));
            assert_eq!(tokio::fs::read(&store).await.unwrap(), saved);
            assert_eq!(backend.jobs.lock().await["job0"].state, JobState::Ready);
        }
    }

    struct BlockingStart {
        unreachable: std::sync::atomic::AtomicBool,
        hold_job: std::sync::atomic::AtomicBool,
        job_entered: tokio::sync::Semaphore,
        job_release: tokio::sync::Semaphore,
        command_lock: Mutex<()>,
        bounded_controls: std::sync::atomic::AtomicBool,
        reword_unsent: std::sync::atomic::AtomicBool,
        reported_state: std::sync::Mutex<Option<PrinterState>>,
        fleet: Vec<String>,
        controls: Mutex<Vec<(String, String)>>,
        jobs: Mutex<HashMap<String, Job>>,
        entered: Semaphore,
        release: Semaphore,
        controls_sent: Semaphore,
        start_error: AtomicUsize,
        calls: AtomicUsize,
        actions: AtomicUsize,
        fail_status: std::sync::atomic::AtomicBool,
        manual_bed_check: std::sync::atomic::AtomicBool,
        remove_prepared: std::sync::atomic::AtomicBool,
        stop_loses_status: std::sync::atomic::AtomicBool,
        history_metadata: std::sync::atomic::AtomicBool,
        delayed_job: std::sync::atomic::AtomicBool,
        refuse_cancel: std::sync::atomic::AtomicBool,
        hold_cancel_send: std::sync::atomic::AtomicBool,
        cancel_entered: Semaphore,
        cancel_release: Semaphore,
        // 1: Stop ends the job, waits, then succeeds. 2: the same, then its outcome is unknown. 3: nothing was sent.
        hold_stop: AtomicUsize,
        stop_entered: Semaphore,
        stop_release: Semaphore,
    }

    impl BlockingStart {
        fn new() -> Self {
            Self {
                command_lock: Mutex::new(()),
                bounded_controls: std::sync::atomic::AtomicBool::new(false),
                reword_unsent: std::sync::atomic::AtomicBool::new(false),
                unreachable: std::sync::atomic::AtomicBool::new(false),
                hold_job: std::sync::atomic::AtomicBool::new(false),
                job_entered: tokio::sync::Semaphore::new(0),
                job_release: tokio::sync::Semaphore::new(0),
                reported_state: std::sync::Mutex::new(None),
                fleet: vec!["one".into(), "two".into()],
                controls: Mutex::new(Vec::new()),
                jobs: Mutex::new(HashMap::new()),
                entered: Semaphore::new(0),
                release: Semaphore::new(0),
                controls_sent: Semaphore::new(0),
                start_error: AtomicUsize::new(0),
                calls: AtomicUsize::new(0),
                actions: AtomicUsize::new(0),
                fail_status: std::sync::atomic::AtomicBool::new(false),
                manual_bed_check: std::sync::atomic::AtomicBool::new(false),
                remove_prepared: std::sync::atomic::AtomicBool::new(false),
                stop_loses_status: std::sync::atomic::AtomicBool::new(false),
                history_metadata: std::sync::atomic::AtomicBool::new(false),
                delayed_job: std::sync::atomic::AtomicBool::new(false),
                refuse_cancel: std::sync::atomic::AtomicBool::new(false),
                hold_cancel_send: std::sync::atomic::AtomicBool::new(false),
                cancel_entered: Semaphore::new(0),
                cancel_release: Semaphore::new(0),
                hold_stop: AtomicUsize::new(0),
                stop_entered: Semaphore::new(0),
                stop_release: Semaphore::new(0),
            }
        }

        async fn command_guard(&self) -> Result<(), Error> {
            if self.reword_unsent.load(Ordering::SeqCst) {
                return Err(Error::NotSent(
                    "No command left the backend. Read fresh status and confirm again.".into(),
                ));
            }
            if self.bounded_controls.load(Ordering::SeqCst) {
                crate::stop_deadline::run(async {
                    let _held = self.command_lock.lock().await;
                    crate::stop_deadline::sending()
                })
                .await?;
            }
            Ok(())
        }

        async fn wait_for_start(&self) {
            timeout(Duration::from_secs(30), self.entered.acquire())
                .await
                .unwrap()
                .unwrap()
                .forget();
        }
    }

    impl Backend for BlockingStart {
        fn bed_ready(&self, _printer: &str, _detail: Option<&str>) -> bool {
            !self.manual_bed_check.load(Ordering::SeqCst)
        }

        fn printers(&self) -> Reply<'_, Vec<Printer>> {
            Box::pin(async {
                if self.fail_status.load(Ordering::SeqCst) {
                    return Err(Error::Unavailable);
                }
                let jobs = self.jobs.lock().await;
                Ok(self
                    .fleet
                    .iter()
                    .map(String::as_str)
                    .map(|id| {
                        let active = jobs.values().find(|job| {
                            job.printer == id
                                && matches!(job.state, JobState::Printing | JobState::Paused)
                        });
                        Printer {
                            id: id.into(),
                            name: id.into(),
                            model: "Test printer".into(),
                            state: if let Some(state) = *self.reported_state.lock().unwrap() {
                                state
                            } else if active.is_some_and(|job| job.state == JobState::Paused) {
                                PrinterState::Paused
                            } else if active.is_some() {
                                PrinterState::Printing
                            } else {
                                PrinterState::Idle
                            },
                            controls: crate::backend::ALL_CONTROLS
                                .iter()
                                .map(|action| (*action).into())
                                .collect(),
                            job_id: active.map(|job| job.id.clone()),
                            job_name: active.map(|job| job.name.clone()),
                            camera: false,
                            job_path: None,
                            detail: None,
                            needs_clearing: Some(false),
                            needs_clearing_reason: None,
                            progress: None,
                            seconds_left: None,
                            nozzle_temperature: None,
                            slots: Vec::new(),
                            bed_temperature: None,
                        }
                    })
                    .collect())
            })
        }

        fn prepare<'a>(
            &'a self,
            id: &'a str,
            path: &'a Path,
            printer: &'a str,
            _options: Options,
        ) -> Reply<'a, Estimate> {
            Box::pin(async move {
                self.jobs.lock().await.insert(
                    id.into(),
                    Job {
                        id: id.into(),
                        printer: printer.into(),
                        name: id.into(),
                        state: JobState::Ready,
                        estimate: Estimate::default(),
                        progress: None,
                        seconds_left: None,
                        detail: None,
                    },
                );
                if self.remove_prepared.load(Ordering::SeqCst) {
                    tokio::fs::remove_file(path).await.unwrap();
                }
                Ok(Estimate::default())
            })
        }

        fn history_file<'a>(&'a self, _id: &'a str) -> Reply<'a, Option<(String, u64)>> {
            Box::pin(async {
                Ok(self
                    .history_metadata
                    .load(Ordering::SeqCst)
                    .then(|| ("output.gcode".into(), 123)))
            })
        }

        fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Box::pin(async move {
                self.command_guard().await?;
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.entered.add_permits(1);
                timeout(Duration::from_secs(30), self.release.acquire())
                    .await
                    .unwrap()
                    .unwrap()
                    .forget();
                match self.start_error.load(Ordering::SeqCst) {
                    1 => return Err(Error::NotSent("Nothing was sent.".into())),
                    2 => return Err(Error::Failed("Start outcome is unknown.".into())),
                    _ => {}
                }
                let mut jobs = self.jobs.lock().await;
                let job = jobs.get_mut(id).ok_or(Error::NotFound)?;
                if job.state == JobState::Ready {
                    job.state = JobState::Printing;
                }
                Ok(job.clone())
            })
        }

        fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Box::pin(async move {
                if self.refuse_cancel.swap(false, Ordering::SeqCst) {
                    self.cancel_entered.add_permits(1);
                    timeout(Duration::from_secs(30), self.cancel_release.acquire())
                        .await
                        .unwrap()
                        .unwrap()
                        .forget();
                    return Err(Error::NotSent("Cancel was not sent. Confirm again.".into()));
                }
                self.command_guard().await?;
                if self.hold_cancel_send.load(Ordering::SeqCst) {
                    crate::stop_deadline::sending()?;
                    self.cancel_entered.add_permits(1);
                    self.cancel_release.acquire().await.unwrap().forget();
                }
                let mut jobs = self.jobs.lock().await;
                let job = jobs.get_mut(id).ok_or(Error::NotFound)?;
                job.state = JobState::Cancelled;
                self.controls
                    .lock()
                    .await
                    .push(("cancel".into(), job.printer.clone()));
                self.controls_sent.add_permits(1);
                Ok(job.clone())
            })
        }

        fn stop<'a>(
            &'a self,
            printer: &'a str,
            _identity: &'a str,
            _name: &'a str,
            _path: Option<&'a str>,
        ) -> Reply<'a, Printer> {
            // No live execution yet: still return promptly while Start is blocked.
            Box::pin(async move {
                self.command_guard().await?;
                self.controls
                    .lock()
                    .await
                    .push(("stop".into(), printer.into()));
                self.controls_sent.add_permits(1);
                let hold = self.hold_stop.load(Ordering::SeqCst);
                if hold != 0 {
                    for job in self.jobs.lock().await.values_mut() {
                        if job.printer == printer {
                            job.state = JobState::Cancelled;
                        }
                    }
                    self.stop_entered.add_permits(1);
                    timeout(Duration::from_secs(60), self.stop_release.acquire())
                        .await
                        .unwrap()
                        .unwrap()
                        .forget();
                    if hold == 2 {
                        return Err(Error::Failed("Stop outcome is unknown.".into()));
                    }
                    if hold == 3 {
                        return Err(Error::NotSent("No Stop was sent.".into()));
                    }
                }
                let result = self.printer(printer).await;
                if self.stop_loses_status.load(Ordering::SeqCst) {
                    self.fail_status.store(true, Ordering::SeqCst);
                }
                result
            })
        }

        fn clear<'a>(&'a self, _printer: &'a str) -> Reply<'a, ()> {
            Box::pin(async {
                self.actions.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }

        fn pause<'a>(&'a self, _printer: &'a str) -> Reply<'a, Job> {
            Box::pin(async {
                self.command_guard().await?;
                self.actions.fetch_add(1, Ordering::SeqCst);
                Err(Error::Busy)
            })
        }

        fn resume<'a>(&'a self, _printer: &'a str) -> Reply<'a, Job> {
            Box::pin(async {
                self.command_guard().await?;
                self.actions.fetch_add(1, Ordering::SeqCst);
                Err(Error::Busy)
            })
        }

        fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Box::pin(async move {
                if self.delayed_job.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                if self.hold_job.swap(false, Ordering::SeqCst) {
                    self.job_entered.add_permits(1);
                    timeout(Duration::from_secs(30), self.job_release.acquire())
                        .await
                        .unwrap()
                        .unwrap()
                        .forget();
                }
                if self.unreachable.load(Ordering::SeqCst) {
                    return Err(Error::Unavailable);
                }
                self.jobs
                    .lock()
                    .await
                    .get(id)
                    .cloned()
                    .ok_or(Error::NotFound)
            })
        }

        fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
            Box::pin(async move {
                self.jobs.lock().await.remove(id);
                Ok(())
            })
        }
    }

    async fn prepared(printers: &[&str]) -> (tempfile::TempDir, Safety, Arc<BlockingStart>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviewed.3mf");
        tokio::fs::write(&path, b"synthetic reviewed bytes")
            .await
            .unwrap();
        let backend = Arc::new(BlockingStart::new());
        let safety = Safety::new(backend.clone());
        for (index, printer) in printers.iter().enumerate() {
            safety
                .prepare(&format!("job{index}"), &path, printer, Options::default())
                .await
                .unwrap();
        }
        (dir, safety, backend)
    }

    #[tokio::test]
    async fn every_non_idle_state_refuses_start_and_keeps_stop_available() {
        for state in [
            PrinterState::Printing,
            PrinterState::Paused,
            PrinterState::Busy,
            PrinterState::Attention,
            PrinterState::Error,
            PrinterState::Offline,
        ] {
            let (_dir, safety, backend) = prepared(&["one"]).await;
            *backend.reported_state.lock().unwrap() = Some(state);
            assert!(safety.start("job0").await.is_err(), "{state:?}");
            assert_eq!(backend.calls.load(Ordering::SeqCst), 0, "{state:?}");
            assert!(safety.stop("one", "", "", None).await.is_ok(), "{state:?}");
        }
    }

    fn spawn_start(
        safety: &Safety,
        id: &'static str,
    ) -> tokio::task::JoinHandle<Result<Job, Error>> {
        let safety = safety.clone();
        tokio::spawn(async move { safety.start(id).await })
    }

    #[tokio::test]
    async fn history_metadata_and_missing_source_do_not_send_machine_actions() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        let path = dir.path().join("reviewed.3mf");
        backend.history_metadata.store(true, Ordering::SeqCst);
        safety
            .prepare("metadata", &path, "one", Options::default())
            .await
            .unwrap();
        let records = safety.history_pending.records.lock().await;
        let record = records.get("metadata").unwrap();
        assert_eq!(record.file_name.as_deref(), Some("output.gcode"));
        assert_eq!(record.file_size, Some(123));
        drop(records);
        backend.history_metadata.store(false, Ordering::SeqCst);
        backend.remove_prepared.store(true, Ordering::SeqCst);
        safety
            .prepare("removed", &path, "one", Options::default())
            .await
            .unwrap();
        assert!(!safety
            .history_pending
            .records
            .lock()
            .await
            .contains_key("removed"));
        assert!(safety.review_digest(Some("removed")).await.is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
        safety.flush_history().await;
    }

    #[tokio::test]
    async fn successful_stop_still_requires_bed_check_when_status_disappears() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        backend.stop_loses_status.store(true, Ordering::SeqCst);
        let reply = safety.stop("one", "", "", None).await.unwrap();
        assert_eq!(reply.needs_clearing, Some(true));
        assert_eq!(reply.state, PrinterState::Idle);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(safety.state.lock().await.cleared.get("one"), Some(&false));
    }

    #[tokio::test]
    async fn seventy_ending_jobs_retry_after_permit_saturation_exactly_once() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        let template = backend.job("job0").await.unwrap();
        let permits = safety
            .history_tasks
            .clone()
            .acquire_many_owned(64)
            .await
            .unwrap();
        for i in 0..70 {
            let id = format!("ending{i}");
            let mut job = template.clone();
            job.id = id.clone();
            job.state = JobState::Done;
            backend.jobs.lock().await.insert(id.clone(), job.clone());
            safety
                .history_pending
                .records
                .lock()
                .await
                .insert(id.clone(), pending_record("one", &id, true));
            safety.record_job_best_effort(&job);
        }
        assert_eq!(safety.history_pending.records.lock().await.len(), 70);
        drop(permits);
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 70);
        for i in 0..70 {
            let id = format!("ending{i}");
            assert_eq!(
                records
                    .iter()
                    .filter(|r| r.job_id.as_deref() == Some(id.as_str()))
                    .count(),
                1
            );
        }
        crate::history::tests::assert_outcome_exports(dir.path(), "done", 70).await;
        assert!(safety.history_pending.records.lock().await.is_empty());
    }

    #[tokio::test]
    async fn saturated_start_metadata_and_clear_are_retried() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), pending_record("one", "job0", false));
        let permits = safety
            .history_tasks
            .clone()
            .acquire_many_owned(64)
            .await
            .unwrap();
        safety.queue_history(HistoryTask::Started(
            "job0".into(),
            "2026-01-01T00:00:00Z".into(),
        ));
        let mut clear = pending_record("one", "unused", false);
        clear.job_id = None;
        clear.outcome = "bed_clear".into();
        clear.ended_at = crate::history::now();
        safety.queue_history(HistoryTask::Clear(Box::new(clear)));
        drop(permits);
        safety.poll_history(false).await.unwrap();
        safety.flush_history().await;
        assert!(safety.history_pending.records.lock().await["job0"]
            .started_at
            .is_some());
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, "bed_clear");
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn history_without_identity_and_saturated_queue_preserve_state() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let job = backend.job("job0").await.unwrap();
        safety.record_job(&job, None).await.unwrap();
        let safety = safety.with_history(dir.path().to_path_buf());
        let record = crate::history::Record {
            statistics: Default::default(),
            progress: None,
            cost: None,
            who: None,
            printer: "one".into(),
            printer_kind: "simulated".into(),
            job_id: None,
            job_name: None,
            file_name: None,
            file_size: None,
            source: None,
            outcome: String::new(),
            started_at: None,
            ended_at: String::new(),
            duration_seconds: None,
            estimate: None,
        };
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("orphan".into(), record.clone());
        safety
            .poll_history_records(false, vec![record.clone()])
            .await
            .unwrap();
        assert_eq!(safety.history_pending.records.lock().await.len(), 1);
        let permit = safety
            .history_tasks
            .clone()
            .acquire_many_owned(64)
            .await
            .unwrap();
        safety.queue_history(HistoryTask::Clear(Box::new(record)));
        assert!(!dir.path().join("history.jsonl").exists());
        drop(permit);
        safety.flush_history().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn nonterminal_history_poll_keeps_pending_and_unknown_jobs() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        let path = dir.path().join("reviewed.3mf");
        safety
            .prepare("job0", &path, "one", Options::default())
            .await
            .unwrap();
        let records = safety
            .history_pending
            .records
            .lock()
            .await
            .values()
            .cloned()
            .collect();
        safety.poll_history_records(false, records).await.unwrap();
        assert_eq!(safety.history_pending.records.lock().await.len(), 1);
        backend.jobs.lock().await.remove("job0");
        let mut records = safety.history_pending.records.lock().await;
        records.get_mut("job0").unwrap().started_at = Some(crate::history::now());
        drop(records);
        safety.poll_history(false).await.unwrap();
        assert_eq!(safety.history_pending.records.lock().await.len(), 1);
        safety.flush_history().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn pending_capacity_does_not_discard_review_or_existing_history() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        let path = dir.path().join("reviewed.3mf");
        safety
            .prepare("job0", &path, "one", Options::default())
            .await
            .unwrap();
        let mut records = safety.history_pending.records.lock().await;
        let record = records.get("job0").unwrap().clone();
        for i in 1..5000 {
            records.insert(format!("pending{i}"), record.clone());
        }
        drop(records);
        safety
            .prepare("extra", &path, "one", Options::default())
            .await
            .unwrap();
        assert!(safety.review_digest(Some("extra")).await.unwrap().is_some());
        assert_eq!(safety.history_pending.records.lock().await.len(), 5000);
        assert!(!safety
            .history_pending
            .records
            .lock()
            .await
            .contains_key("extra"));
        safety.flush_history().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn start_failure_preserves_uncertainty_and_concurrent_stop() {
        for (failure, stop) in [(1, false), (1, true), (2, false)] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let safety = safety.with_history(dir.path().to_path_buf());
            safety
                .prepare(
                    "job0",
                    &dir.path().join("reviewed.3mf"),
                    "one",
                    Options::default(),
                )
                .await
                .unwrap();
            safety.clear("one").await.unwrap();
            backend.start_error.store(failure, Ordering::SeqCst);
            let start = safety.start("job0");
            let other = async {
                backend.wait_for_start().await;
                if stop {
                    safety.stop("one", "job0", "job0", None).await.unwrap();
                }
                backend.release.add_permits(1);
            };
            let (result, ()) = tokio::join!(start, other);
            assert!(result.is_err());
            assert_eq!(
                safety.state.lock().await.cleared.get("one"),
                Some(&(!stop && failure == 1))
            );
            assert_eq!(
                safety
                    .history_pending
                    .records
                    .lock()
                    .await
                    .get("job0")
                    .unwrap()
                    .started_at
                    .is_some(),
                failure == 2
            );
            assert_eq!(
                safety.state.lock().await.stop_required.contains("one"),
                stop
            );
        }
    }

    #[tokio::test]
    async fn unsent_start_preserves_bed_acknowledgement_and_history() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().to_path_buf());
        safety
            .prepare(
                "job0",
                &dir.path().join("reviewed.3mf"),
                "one",
                Options::default(),
            )
            .await
            .unwrap();
        safety.clear("one").await.unwrap();
        let before = serde_json::to_value(&*safety.history_pending.records.lock().await).unwrap();
        backend.reword_unsent.store(true, Ordering::SeqCst);
        assert!(matches!(safety.start("job0").await, Err(Error::NotSent(_))));
        assert_eq!(safety.state.lock().await.cleared.get("one"), Some(&true));
        assert_eq!(
            serde_json::to_value(&*safety.history_pending.records.lock().await).unwrap(),
            before
        );
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        backend.reword_unsent.store(false, Ordering::SeqCst);
        backend.release.add_permits(1);
        assert_eq!(
            safety.start("job0").await.unwrap().state,
            JobState::Printing
        );
    }

    #[tokio::test]
    async fn only_a_start_that_may_have_been_sent_stays_attempted() {
        for case in ["unsaved", "unsent", "uncertain"] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let store = dir.path().join("safety.json");
            // A folder in place of the file makes the save before Start fail.
            if case == "unsaved" {
                tokio::fs::create_dir(&store).await.unwrap();
            }
            let safety = safety.with_store(store.clone());
            let cleared = safety.clear("one").await;
            assert_eq!(cleared.is_err(), case == "unsaved", "{case}");
            safety.state.lock().await.cleared.insert("one".into(), true);
            let error = if case == "uncertain" { 2 } else { 1 };
            backend.start_error.store(error, Ordering::SeqCst);
            backend.release.add_permits(1);
            assert!(safety.start("job0").await.is_err(), "{case}");
            assert_eq!(
                backend.calls.load(Ordering::SeqCst),
                usize::from(case != "unsaved"),
                "{case}"
            );
            let kept = case == "uncertain";
            assert_eq!(safety.start_attempted(Some("job0")).await, kept, "{case}");
            if case != "unsaved" {
                let restarted = Safety::new(backend.clone()).with_store(store.clone());
                restarted.restore(&store).await.unwrap();
                assert_eq!(
                    restarted.start_attempted(Some("job0")).await,
                    kept,
                    "{case}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_start_waits_for_a_cancel_that_is_just_being_recorded() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        safety.clear("one").await.unwrap();
        backend.release.add_permits(1);
        // Cancel holds this list only while it adds its mark. Start must read it afterwards.
        let mut stops = safety.stops.lock().await;
        let start = safety.start("job0");
        tokio::pin!(start);
        assert!(timeout(Duration::from_millis(200), &mut start)
            .await
            .is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        stops.insert("job0".into(), 1);
        drop(stops);
        assert!(matches!(start.await, Err(Error::Refused(message))
            if message == "Start was cancelled. Prepare a new job."));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn waiting_jobs_never_wait_for_a_save_on_the_way_to_cancel() {
        let (_dir, safety, _backend) = prepared(&["one"]).await;
        let mut state = safety.state.lock().await;
        state.reviews.get_mut("job0").unwrap().attempted = true;
        *safety.checkpoint_reviews.lock().unwrap() = Some(state.reviews.clone());
        let waiting = timeout(Duration::from_secs(1), safety.waiting_jobs(&["job0"]))
            .await
            .unwrap()
            .unwrap();
        assert!(waiting.is_empty());
        drop(state);
    }

    #[tokio::test]
    async fn restart_immediately_after_unsent_controls_never_grants_permission() {
        for action in [
            "start",
            "start_backend",
            "stop",
            "cancel",
            "pause",
            "resume",
        ] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let store = dir.path().join("safety.json");
            let safety = safety
                .with_history(dir.path().to_path_buf())
                .with_store(store.clone());
            safety
                .prepare(
                    "job0",
                    &dir.path().join("reviewed.3mf"),
                    "one",
                    Options::default(),
                )
                .await
                .unwrap();
            backend.manual_bed_check.store(true, Ordering::SeqCst);
            safety.clear("one").await.unwrap();
            let job_state = match action {
                "start" | "start_backend" => JobState::Ready,
                "resume" => JobState::Paused,
                _ => JobState::Printing,
            };
            backend.jobs.lock().await.get_mut("job0").unwrap().state = job_state;
            // Establish a durable baseline, then do no shutdown/save after refusal.
            safety.flush_history().await;
            let history =
                serde_json::to_value(&*safety.history_pending.records.lock().await).unwrap();
            if action == "start_backend" {
                backend.start_error.store(1, Ordering::SeqCst);
                backend.release.add_permits(1);
            } else {
                backend.reword_unsent.store(true, Ordering::SeqCst);
            }
            let result = match action {
                "start" | "start_backend" => safety.start("job0").await.map(|_| ()),
                "stop" => safety.stop("one", "job0", "job0", None).await.map(|_| ()),
                "cancel" => safety.cancel("job0").await.map(|_| ()),
                "pause" => safety.pause("one").await.map(|_| ()),
                _ => safety.resume("one").await.map(|_| ()),
            };
            assert!(matches!(result, Err(Error::NotSent(_))), "{action}");
            drop(safety);
            let restarted = Safety::new(backend.clone())
                .with_history(dir.path().to_path_buf())
                .with_store(store.clone());
            restarted.restore(&store).await.unwrap();
            assert_eq!(
                restarted.printer("one").await.unwrap().needs_clearing,
                Some(true),
                "{action}"
            );
            assert!(restarted.stops.lock().await.is_empty(), "{action}");
            assert_eq!(
                restarted.job("job0").await.unwrap().state,
                job_state,
                "{action}"
            );
            assert_eq!(
                serde_json::to_value(&*restarted.history_pending.records.lock().await).unwrap(),
                history,
                "{action}"
            );
            assert!(!restarted.stop_receipt_path("one").unwrap().exists());
            assert!(backend.controls.lock().await.is_empty());
            assert_eq!(backend.actions.load(Ordering::SeqCst), 1); // Only Clear.
            assert_eq!(
                backend.calls.load(Ordering::SeqCst),
                usize::from(action == "start_backend")
            );
            if job_state == JobState::Ready {
                backend.reword_unsent.store(false, Ordering::SeqCst);
                assert_bed_check_refusal(&restarted, &backend, "job0").await;
            }
        }
    }

    #[tokio::test]
    async fn unsent_cancel_allows_fresh_confirmed_start() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        backend.reword_unsent.store(true, Ordering::SeqCst);
        assert!(matches!(
            safety.cancel("job0").await,
            Err(Error::NotSent(_))
        ));
        backend.reword_unsent.store(false, Ordering::SeqCst);
        let confirmations = crate::confirmation::Confirmations::new(None);
        let intent = crate::confirmation::Intent {
            action: "start".into(),
            printer: "one".into(),
            job: Some("job0".into()),
        };
        let challenge = confirmations
            .issue(
                &safety,
                intent.clone(),
                Duration::ZERO,
                Duration::from_secs(3600),
            )
            .await
            .unwrap();
        confirmations
            .consume(&safety, &challenge.id, &intent, None, Duration::ZERO)
            .await
            .unwrap();
        backend.release.add_permits(1);
        assert_eq!(
            safety.start("job0").await.unwrap().state,
            JobState::Printing
        );
        assert!(backend.controls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn each_withdrawn_cancel_removes_one_mark() {
        let (_dir, safety, _backend) = prepared(&["one"]).await;
        safety.stops.lock().await.insert("job0".into(), 3);
        for left in [Some(2), Some(1), None] {
            safety.withdraw_cancel("job0").await;
            let marks = safety.stops.lock().await.get("job0").copied();
            assert_eq!(marks, left);
        }
    }

    #[tokio::test]
    async fn a_finished_save_leaves_no_old_reviews_behind() {
        let (dir, safety, _backend) = prepared(&["one"]).await;
        let safety = safety.with_store(dir.path().join("safety.json"));
        let state = safety.state.lock().await;
        assert!(state.reviews.contains_key("job0"));
        safety.checkpoint(&state).await.unwrap();
        assert!(safety.checkpoint_reviews.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn unsent_cancel_withdraws_only_its_own_mark() {
        for concurrent in [false, true] {
            let (_dir, safety, backend) = prepared(&["one"]).await;
            backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
            backend.refuse_cancel.store(true, Ordering::SeqCst);
            let refused = async {
                assert!(matches!(
                    safety.cancel("job0").await,
                    Err(Error::NotSent(_))
                ));
            };
            let other = async {
                timeout(Duration::from_secs(30), backend.cancel_entered.acquire())
                    .await
                    .unwrap()
                    .unwrap()
                    .forget();
                if concurrent {
                    assert_eq!(
                        safety.cancel("job0").await.unwrap().state,
                        JobState::Cancelled
                    );
                }
                backend.cancel_release.add_permits(1);
            };
            tokio::join!(refused, other);
            if concurrent {
                assert!(safety.stops.lock().await.contains_key("job0"));
                assert_eq!(safety.job("job0").await.unwrap().state, JobState::Cancelled);
            } else {
                assert!(!safety.stops.lock().await.contains_key("job0"));
                assert_eq!(safety.job("job0").await.unwrap().state, JobState::Printing);
                assert!(backend.controls.lock().await.is_empty());
                assert_eq!(
                    safety.cancel("job0").await.unwrap().state,
                    JobState::Cancelled
                );
            }
            assert_eq!(backend.controls.lock().await.len(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_stop_and_cancel_are_sent_once() {
        check_combined_stop_cancel("sent").await;
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_stop_survives_unsent_cancel() {
        check_combined_stop_cancel("refused").await;
    }

    #[tokio::test(start_paused = true)]
    async fn stop_expires_while_cancel_is_sending() {
        check_combined_stop_cancel("expired").await;
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_stop_and_cancel_survive_shutdown() {
        check_combined_stop_cancel("shutdown").await;
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_unsent_stop_and_cancel_leave_no_bed_check() {
        check_combined_stop_cancel("both_unsent").await;
    }

    async fn check_combined_stop_cancel(case: &str) {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        safety
            .prepare(
                "job0",
                &dir.path().join("reviewed.3mf"),
                "one",
                Options::default(),
            )
            .await
            .unwrap();
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        safety
            .history_pending
            .records
            .lock()
            .await
            .get_mut("job0")
            .unwrap()
            .started_at = Some(crate::history::now());
        // Both confirmations are fresh before either dispatch begins.
        let confirmations = crate::confirmation::Confirmations::new(None);
        for action in ["stop", "cancel"] {
            let intent = crate::confirmation::Intent {
                action: action.into(),
                printer: "one".into(),
                job: (action == "cancel").then(|| "job0".into()),
            };
            let challenge = confirmations
                .issue(
                    &safety,
                    intent.clone(),
                    Duration::ZERO,
                    Duration::from_secs(3600),
                )
                .await
                .unwrap();
            confirmations
                .consume(&safety, &challenge.id, &intent, None, Duration::ZERO)
                .await
                .unwrap();
        }
        let both_unsent = case == "both_unsent";
        let refused = case == "refused" || both_unsent;
        let expired = case == "expired" || both_unsent;
        backend.reword_unsent.store(both_unsent, Ordering::SeqCst);
        backend.refuse_cancel.store(refused, Ordering::SeqCst);
        backend.hold_cancel_send.store(!refused, Ordering::SeqCst);
        let cancel = async { crate::stop_deadline::run(safety.cancel("job0")).await };
        let stop = async {
            backend.cancel_entered.acquire().await.unwrap().forget();
            let held = backend.command_lock.lock().await;
            backend.bounded_controls.store(expired, Ordering::SeqCst);
            let dispatch = crate::stop_deadline::run(safety.stop("one", "job0", "job0", None));
            let result = if case == "shutdown" {
                let (result, shutdown) = tokio::join!(dispatch, safety.shutdown());
                shutdown.unwrap();
                result
            } else {
                dispatch.await
            };
            drop(held);
            backend.cancel_release.add_permits(1);
            result
        };
        let (cancel, stop) = tokio::join!(cancel, stop);
        assert_eq!(cancel.is_ok(), !refused);
        assert_eq!(stop.is_ok(), !expired);
        if refused {
            assert!(matches!(cancel, Err(Error::NotSent(_))));
        }
        if expired {
            assert!(matches!(stop, Err(Error::NotSent(_))));
        }
        let sent = backend.controls.lock().await.clone();
        assert_eq!(
            sent.iter().filter(|(action, _)| action == "cancel").count(),
            usize::from(!refused)
        );
        assert_eq!(
            sent.iter().filter(|(action, _)| action == "stop").count(),
            usize::from(!expired)
        );
        assert_eq!(
            safety.printer("one").await.unwrap().needs_clearing,
            Some(!sent.is_empty())
        );
        if both_unsent {
            assert!(!safety.stops.lock().await.contains_key("job0"));
            assert_eq!(safety.job("job0").await.unwrap().state, JobState::Printing);
            safety.printer("one").await.unwrap();
            tokio::task::yield_now().await;
            assert!(backend.controls.lock().await.is_empty());
            assert_eq!(safety.history_pending.records.lock().await.len(), 1);
            safety.shutdown().await.unwrap();
            assert!(
                crate::history::query(dir.path(), &crate::history::Filter::default())
                    .await
                    .unwrap()
                    .is_empty()
            );
            return;
        }
        // Stop's synthetic status can remain Printing after an unsent Cancel.
        // Reconcile the terminal job as the next printer status would do.
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Cancelled;
        safety.poll_history(true).await.unwrap();
        safety.shutdown().await.unwrap();
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert!(matches!(
            records[0].outcome.as_str(),
            "stopped" | "cancelled"
        ));
        for _ in 0..3 {
            safety.job("job0").await.unwrap();
            safety.printer("one").await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(*backend.controls.lock().await, sent);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn unsent_stop_and_cancel_preserve_history_and_bed_check() {
        check_unsent_bookkeeping(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn reworded_unsent_stop_and_cancel_preserve_history_and_bed_check() {
        check_unsent_bookkeeping(true).await;
    }

    async fn check_unsent_bookkeeping(reword: bool) {
        for action in ["stop", "cancel"] {
            let (dir, safety, backend) = prepared(&["one"]).await;
            let safety = safety
                .with_history(dir.path().to_path_buf())
                .with_store(dir.path().join("safety.json"));
            safety
                .prepare(
                    "job0",
                    &dir.path().join("reviewed.3mf"),
                    "one",
                    Options::default(),
                )
                .await
                .unwrap();
            backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
            safety
                .history_pending
                .records
                .lock()
                .await
                .get_mut("job0")
                .unwrap()
                .started_at = Some(crate::history::now());
            let history =
                serde_json::to_value(&*safety.history_pending.records.lock().await).unwrap();
            let confirmations = crate::confirmation::Confirmations::new(None);
            let intent = crate::confirmation::Intent {
                action: action.into(),
                printer: "one".into(),
                job: (action == "cancel").then(|| "job0".into()),
            };
            let challenge = confirmations
                .issue(
                    &safety,
                    intent.clone(),
                    Duration::ZERO,
                    Duration::from_secs(3600),
                )
                .await
                .unwrap();
            confirmations
                .consume(&safety, &challenge.id, &intent, None, Duration::ZERO)
                .await
                .unwrap();
            let before = safety.printer("one").await.unwrap();
            backend.reword_unsent.store(reword, Ordering::SeqCst);
            backend.bounded_controls.store(true, Ordering::SeqCst);
            let held = backend.command_lock.lock().await;
            let result = if action == "stop" {
                safety.stop("one", "job0", "job0", None).await.map(|_| ())
            } else {
                safety.cancel("job0").await.map(|_| ())
            };
            assert!(result
                .as_ref()
                .err()
                .is_some_and(|error| matches!(error, Error::NotSent(_))));
            assert!(backend.controls.lock().await.is_empty());
            assert_eq!(backend.jobs.lock().await["job0"].state, JobState::Printing);
            let state = safety.state.lock().await;
            assert!(!state.stop_required.contains("one"));
            assert!(!state.bed_reasons.contains_key("one"));
            drop(state);
            let after = safety.printer("one").await.unwrap();
            assert_eq!(after.needs_clearing, before.needs_clearing);
            assert_eq!(after.needs_clearing_reason, before.needs_clearing_reason);
            assert!(!safety.stop_receipt_path("one").unwrap().exists());
            assert_eq!(
                serde_json::to_value(&*safety.history_pending.records.lock().await).unwrap(),
                history
            );
            let retry = confirmations
                .consume(&safety, &challenge.id, &intent, None, Duration::ZERO)
                .await;
            // A used confirmation is refused before anything reaches the printer.
            assert!(matches!(retry, Err(Error::NotSent(message))
                if message == "This confirmation is no longer available. Ask for a new confirmation."));
            drop(held);
            tokio::task::yield_now().await;
            assert!(backend.controls.lock().await.is_empty());
        }
    }

    #[tokio::test]
    async fn stop_blocks_sensor_ready_jobs_until_fresh_clear() {
        let (_dir, safety, backend) = prepared(&["one", "one"]).await;
        safety.stop("one", "", "", None).await.unwrap();
        assert_eq!(
            safety.printer("one").await.unwrap().needs_clearing,
            Some(true)
        );
        assert!(safety.start("job1").await.is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        safety.clear("one").await.unwrap();
        assert!(!safety.state.lock().await.stop_required.contains("one"));
    }

    #[tokio::test]
    async fn cancel_blocks_other_jobs_only_after_a_started_job() {
        let (_dir, safety, backend) = prepared(&["one", "one"]).await;
        safety.cancel("job0").await.unwrap();
        assert!(!safety.state.lock().await.stop_required.contains("one"));
        let (_dir, safety, backend2) = prepared(&["one", "one"]).await;
        backend2.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        safety.cancel("job0").await.unwrap();
        assert!(safety.state.lock().await.stop_required.contains("one"));
        assert!(safety.start("job1").await.is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend2.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn pending_and_overlapping_stops_block_clear_and_proposals() {
        let (_dir, safety, _backend) = prepared(&["one"]).await;
        let first = safety.block_printer("one");
        let second = safety.block_printer("one");
        drop(first);
        assert_eq!(
            safety.printer("one").await.unwrap().needs_clearing,
            Some(true)
        );
        assert!(safety.clear("one").await.is_err());
        assert!(safety.start("job0").await.is_err());
        drop(second);
    }

    #[tokio::test]
    async fn restored_sensor_ready_jobs_need_fresh_bed_check() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let path = dir.path().join("safety.json");
        safety.save(&path).await.unwrap();
        let restored = Safety::new(backend.clone());
        restored.restore(&path).await.unwrap();
        assert!(restored.start("job0").await.is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn start_lock_serializes_sensor_ready_printer() {
        let (_dir, safety, backend) = prepared(&["one", "one"]).await;
        let first = spawn_start(&safety, "job0");
        backend.wait_for_start().await;
        let mut second = spawn_start(&safety, "job1");
        assert!(timeout(Duration::from_millis(100), &mut second)
            .await
            .is_err());
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        backend.release.add_permits(1);
        assert_eq!(
            timeout(Duration::from_secs(30), first)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Printing
        );
        let result = timeout(Duration::from_secs(30), second)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(Error::Refused(message)) if message.contains("busy")));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn start_lock_does_not_delay_stop_or_cancel() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        let first = spawn_start(&safety, "job0");
        backend.wait_for_start().await;
        timeout(
            Duration::from_secs(30),
            safety.stop("one", "job0", "job0", None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(30), safety.cancel("job0"))
                .await
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        assert!(!first.is_finished());
        backend.release.add_permits(1);
        assert_eq!(
            timeout(Duration::from_secs(30), first)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
    }

    #[tokio::test]
    async fn start_lock_is_independent_per_printer() {
        let (_dir, safety, backend) = prepared(&["one", "two"]).await;
        let first = spawn_start(&safety, "job0");
        backend.wait_for_start().await;
        let second = spawn_start(&safety, "job1");
        backend.wait_for_start().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
        assert!(!first.is_finished());
        backend.release.add_permits(2);
        for task in [first, second] {
            assert_eq!(
                timeout(Duration::from_secs(30), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Printing
            );
        }
    }
    #[tokio::test]
    async fn review_and_start_refusals_send_nothing() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        assert_eq!(safety.review_digest(None).await.unwrap(), None);
        assert_eq!(safety.review_digest(Some("missing")).await.unwrap(), None);
        let path = dir.path().join("reviewed.3mf");
        assert_eq!(
            safety.review_digest(Some("job0")).await.unwrap(),
            Some(hash(b"synthetic reviewed bytes"))
        );
        tokio::fs::write(&path, b"changed").await.unwrap();
        assert!(matches!(safety.review_digest(Some("job0")).await,
            Err(Error::Refused(message)) if message == "Prepared file changed. Prepare and review the job again."));
        assert!(matches!(safety.start("job0").await,
            Err(Error::Refused(message)) if message == "Prepared file or printer changed. Prepare and review the job again."));
        tokio::fs::remove_file(&path).await.unwrap();
        assert!(matches!(safety.start("job0").await,
            Err(Error::Refused(message)) if message == "Prepared file is missing. Prepare and review it again."));
        tokio::fs::write(&path, b"synthetic reviewed bytes")
            .await
            .unwrap();
        safety
            .state
            .lock()
            .await
            .reviews
            .get_mut("job0")
            .unwrap()
            .printer = "two".into();
        assert!(matches!(safety.start("job0").await,
            Err(Error::Refused(message)) if message == "Prepared file or printer changed. Prepare and review the job again."));
        safety.state.lock().await.reviews.remove("job0");
        assert!(matches!(safety.start("job0").await,
            Err(Error::Refused(message)) if message == "This job has no saved review. Prepare and review the job again."));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Ended;
        assert!(matches!(safety.start("job0").await,
            Err(Error::Refused(message)) if message == "This job is not ready to start. Check its status."));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn action_caps_refuse_without_starting() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        for index in 0..64 {
            safety
                .starts
                .lock()
                .await
                .insert(format!("other{index}"), Arc::new(Mutex::new(())));
        }
        assert!(matches!(
            safety.start("job0").await,
            Err(Error::Unavailable)
        ));
        safety.starts.lock().await.clear();
        for index in 0..5000 {
            safety.stops.lock().await.insert(format!("other{index}"), 1);
        }
        assert!(matches!(
            safety.cancel("job0").await,
            Err(Error::Unavailable)
        ));
        assert_eq!(backend.job("job0").await.unwrap().state, JobState::Ready);
        // An existing id remains cancellable at capacity.
        safety.stops.lock().await.remove("other0");
        safety.stops.lock().await.insert("job0".into(), 1);
        assert_eq!(
            safety.cancel("job0").await.unwrap().state,
            JobState::Cancelled
        );
        assert_eq!(
            safety.cancel("job0").await.unwrap().state,
            JobState::Cancelled
        );
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn prepared_file_and_state_size_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large");
        let file = tokio::fs::File::create(&path).await.unwrap();
        file.set_len(200 << 20).await.unwrap();
        assert_eq!(file_bytes(&path).await.unwrap().len(), 200 << 20);
        file.set_len((200 << 20) + 1).await.unwrap();
        assert!(
            matches!(file_bytes(&path).await, Err(Error::Refused(message))
            if message == "Prepared file exceeds 200 MiB. Prepare a smaller job.")
        );
        file.set_len(16 << 20).await.unwrap();
        assert_eq!(read_state(&path).await.unwrap().len(), 16 << 20);
        file.set_len((16 << 20) + 1).await.unwrap();
        assert_eq!(
            read_state(&path).await.unwrap_err().to_string(),
            "State exceeds 16 MiB"
        );
        let safety = Safety::new(Arc::new(BlockingStart::new()));
        assert_eq!(
            safety.restore(&path).await.unwrap_err(),
            "Cannot read safety.json. Check the private data folder and restore a valid backup."
        );
        // Opening a directory fails on Windows; reading it fails on Unix.
        assert!(matches!(
            file_bytes(dir.path()).await,
            Err(Error::Unavailable | Error::Refused(_))
        ));
        tokio::fs::write(&path, b"invalid json").await.unwrap();
        assert_eq!(
            safety.restore(&path).await.unwrap_err(),
            "Cannot read safety.json. Check the private data folder and restore a valid backup."
        );
        assert!(safety.restore(&dir.path().join("absent")).await.is_ok());
    }

    #[tokio::test]
    async fn restore_limits_preserve_existing_reviews() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let path = dir.path().join("state.json");
        for field in ["reviews", "observed", "job_names", "terminal_seen"] {
            let count = if field == "reviews" { 5001 } else { 65 };
            let value = match field {
                "reviews" => {
                    serde_json::json!({"printer":"one", "path":"synthetic", "hash":"digest"})
                }
                "observed" => serde_json::json!([null, null]),
                "job_names" => serde_json::Value::Null,
                _ => serde_json::json!(false),
            };
            let entries: serde_json::Map<String, serde_json::Value> =
                (0..count).map(|i| (i.to_string(), value.clone())).collect();
            let mut state = serde_json::to_value(State::default()).unwrap();
            state[field] = serde_json::Value::Object(entries);
            tokio::fs::write(&path, serde_json::to_vec(&state).unwrap())
                .await
                .unwrap();
            assert_eq!(
                safety.restore(&path).await.unwrap_err(),
                "Safety state in safety.json exceeds its limits. Check the private data folder."
            );
            assert!(safety.state.lock().await.reviews.contains_key("job0"));
        }
        let bad_path = dir.path().join("absent/state.json");
        assert_eq!(
            safety.save(&bad_path).await.unwrap_err(),
            "Cannot save safety state."
        );
        let safety = safety.with_store(bad_path);
        assert!(matches!(safety.start("job0").await, Err(Error::NotSaved)));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    }

    // A print was started, then the service was restarted.
    async fn started_before_restart() -> (tempfile::TempDir, Arc<BlockingStart>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviewed.3mf");
        tokio::fs::write(&path, b"synthetic reviewed bytes")
            .await
            .unwrap();
        let backend = Arc::new(BlockingStart::new());
        let safety = Safety::new(backend.clone())
            .with_history(dir.path().into())
            .with_store(dir.path().join("safety.json"));
        safety
            .prepare("job0", &path, "one", Options::default())
            .await
            .unwrap();
        safety.clear("one").await.unwrap();
        backend.release.add_permits(1);
        safety.start("job0").await.unwrap();
        safety.flush_history().await;
        safety.save(&dir.path().join("safety.json")).await.unwrap();
        (dir, backend)
    }

    async fn restarted(dir: &Path, backend: &Arc<BlockingStart>) -> Safety {
        let safety = Safety::new(backend.clone())
            .with_history(dir.into())
            .with_store(dir.join("safety.json"));
        safety.restore(&dir.join("safety.json")).await.unwrap();
        at(safety, 0)
    }

    fn at(safety: Safety, seconds: u64) -> Safety {
        safety.timing(
            Arc::new(FixedClock(Duration::from_secs(seconds))),
            Duration::from_secs(5),
            Duration::from_secs(900),
        )
    }

    async fn outcomes(safety: &Safety, dir: &Path) -> Vec<String> {
        safety.flush_history().await;
        crate::history::query(dir, &crate::history::Filter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|record| record.outcome)
            .filter(|outcome| outcome != "bed_clear")
            .collect()
    }

    #[tokio::test]
    async fn restart_keeps_a_print_pending_while_its_printer_is_unreachable() {
        for answer in [Some(JobState::Done), None] {
            let (dir, backend) = started_before_restart().await;
            backend.unreachable.store(true, Ordering::SeqCst);
            // Two restarts with the printer out of reach.
            for _ in 0..2 {
                let safety = restarted(dir.path(), &backend).await;
                safety.poll_history(true).await.unwrap();
                safety.poll_history(false).await.unwrap();
                assert!(outcomes(&safety, dir.path()).await.is_empty());
            }
            let safety = restarted(dir.path(), &backend).await;
            safety.poll_history(true).await.unwrap();
            backend.unreachable.store(false, Ordering::SeqCst);
            let expected = if let Some(state) = answer {
                backend.jobs.lock().await.get_mut("job0").unwrap().state = state;
                "done"
            } else {
                backend.jobs.lock().await.clear();
                "unresolved_after_restart"
            };
            // The ordinary poll finishes the job; no further restart is needed.
            for _ in 0..3 {
                safety.poll_history(false).await.unwrap();
            }
            assert_eq!(outcomes(&safety, dir.path()).await, [expected]);
        }
    }

    #[tokio::test]
    async fn restart_waits_while_a_saved_ready_job_comes_from_an_offline_printer() {
        let (dir, backend) = started_before_restart().await;
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Ready;
        *backend.reported_state.lock().unwrap() = Some(PrinterState::Offline);
        let safety = restarted(dir.path(), &backend).await;
        safety.poll_history(true).await.unwrap();
        assert!(outcomes(&safety, dir.path()).await.is_empty());
        *backend.reported_state.lock().unwrap() = Some(PrinterState::Idle);
        safety.poll_history(false).await.unwrap();
        assert_eq!(
            outcomes(&safety, dir.path()).await,
            ["unresolved_after_restart"]
        );
    }

    #[tokio::test]
    async fn restart_gives_up_on_a_silent_printer_only_after_the_limit() {
        let (dir, backend) = started_before_restart().await;
        backend.unreachable.store(true, Ordering::SeqCst);
        let safety = restarted(dir.path(), &backend).await;
        safety.poll_history(true).await.unwrap();
        // A recent print is kept however long this run has waited.
        let safety = at(safety, 1_000_000);
        safety.poll_history(false).await.unwrap();
        assert!(outcomes(&safety, dir.path()).await.is_empty());
        let old = "2026-01-01T00:00:00Z".to_owned();
        safety
            .history_pending
            .records
            .lock()
            .await
            .get_mut("job0")
            .unwrap()
            .started_at = Some(old.clone());
        // The restart waits for this execution, which it tells apart by its start time.
        safety
            .history_awaiting
            .lock()
            .unwrap()
            .get_mut("job0")
            .unwrap()
            .0 = old;
        // An old print still gets ten minutes after a start for the network to come up.
        let safety = at(safety, 599);
        safety.poll_history(false).await.unwrap();
        assert!(outcomes(&safety, dir.path()).await.is_empty());
        let safety = at(safety, 600);
        safety.poll_history(false).await.unwrap();
        safety.poll_history(false).await.unwrap();
        assert_eq!(
            outcomes(&safety, dir.path()).await,
            ["unresolved_after_restart"]
        );
    }

    // The restart's read of job0 is left waiting for the printer's answer.
    async fn held_restart_read(
        dir: &Path,
        backend: &Arc<BlockingStart>,
    ) -> (Safety, tokio::task::JoinHandle<()>) {
        let safety = restarted(dir, backend).await;
        backend.hold_job.store(true, Ordering::SeqCst);
        let poll = tokio::spawn({
            let safety = safety.clone();
            async move { safety.poll_history(true).await.unwrap() }
        });
        timeout(Duration::from_secs(30), backend.job_entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        (safety, poll)
    }

    #[tokio::test]
    async fn stop_during_a_restart_read_is_recorded_as_stopped() {
        // The read finds the job gone while Stop is still out, or ready after Stop returned.
        for gone in [true, false] {
            let (dir, backend) = started_before_restart().await;
            if !gone {
                backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Ready;
            }
            let (safety, poll) = held_restart_read(dir.path(), &backend).await;
            backend.hold_stop.store(usize::from(gone), Ordering::SeqCst);
            let stop = tokio::spawn({
                let safety = safety.clone();
                async move { safety.stop("one", "", "", None).await }
            });
            if gone {
                timeout(Duration::from_secs(30), backend.stop_entered.acquire())
                    .await
                    .unwrap()
                    .unwrap()
                    .forget();
                backend.jobs.lock().await.clear();
                backend.job_release.add_permits(1);
                poll.await.unwrap();
                backend.stop_release.add_permits(1);
                stop.await.unwrap().unwrap();
            } else {
                stop.await.unwrap().unwrap();
                safety.flush_history().await;
                backend.job_release.add_permits(1);
                poll.await.unwrap();
            }
            assert_eq!(outcomes(&safety, dir.path()).await, ["stopped"], "{gone}");
        }
    }

    #[tokio::test]
    async fn cancel_during_a_restart_read_is_recorded_as_cancelled() {
        let (dir, backend) = started_before_restart().await;
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Ready;
        let (safety, poll) = held_restart_read(dir.path(), &backend).await;
        backend.hold_cancel_send.store(true, Ordering::SeqCst);
        let cancel = tokio::spawn({
            let safety = safety.clone();
            async move { safety.cancel("job0").await }
        });
        timeout(Duration::from_secs(30), backend.cancel_entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        backend.job_release.add_permits(1);
        poll.await.unwrap();
        backend.cancel_release.add_permits(1);
        cancel.await.unwrap().unwrap();
        assert_eq!(outcomes(&safety, dir.path()).await, ["cancelled"]);
    }

    #[tokio::test]
    async fn a_job_id_used_again_is_not_treated_as_restored() {
        let (dir, backend) = started_before_restart().await;
        backend.unreachable.store(true, Ordering::SeqCst);
        let safety = restarted(dir.path(), &backend).await;
        safety.poll_history(true).await.unwrap();
        backend.unreachable.store(false, Ordering::SeqCst);
        backend.jobs.lock().await.clear();
        let path = dir.path().join("reviewed.3mf");
        safety
            .prepare("job0", &path, "one", Options::default())
            .await
            .unwrap();
        safety.clear("one").await.unwrap();
        backend.release.add_permits(1);
        safety.start("job0").await.unwrap();
        safety.flush_history().await;
        // Just after Start the job can still read as ready.
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Ready;
        safety.poll_history(false).await.unwrap();
        assert!(outcomes(&safety, dir.path()).await.is_empty());
        assert!(safety.history_awaiting.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn restart_history_reconciles_missing_and_ready_jobs() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        tokio::fs::create_dir(dir.path().join("history"))
            .await
            .unwrap();
        let safety = safety.with_history(dir.path().join("history"));
        let record = crate::history::Record {
            statistics: Default::default(),
            progress: None,
            cost: None,
            who: None,
            printer: "one".into(),
            printer_kind: "simulated".into(),
            job_id: Some("job0".into()),
            job_name: None,
            file_name: None,
            file_size: None,
            source: None,
            outcome: String::new(),
            started_at: Some("2026-01-01T00:00:00Z".into()),
            ended_at: String::new(),
            duration_seconds: None,
            estimate: None,
        };
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("job0".into(), record.clone());
        safety
            .history_source("job0", "synthetic.3mf")
            .await
            .unwrap();
        {
            let records = safety.history_pending.records.lock().await;
            let pending = records.get("job0").unwrap();
            assert_eq!(pending.source.as_deref(), Some("synthetic.3mf"));
            assert_eq!(pending.file_name.as_deref(), Some("synthetic.3mf"));
        }
        safety.history_source("absent", "ignored").await.unwrap();
        // A ready job after restart cannot prove that a previous start completed.
        safety.poll_history(true).await.unwrap();
        assert!(safety.history_pending.records.lock().await.is_empty());
        // A missing job that never started is dropped without inventing an outcome.
        let mut missing = record.clone();
        missing.job_id = Some("missing".into());
        missing.started_at = None;
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("missing".into(), missing.clone());
        safety.poll_history(true).await.unwrap();
        assert!(safety.history_pending.records.lock().await.is_empty());
        // A missing job that did start is preserved as an unresolved execution.
        missing.started_at = record.started_at;
        safety
            .history_pending
            .records
            .lock()
            .await
            .insert("missing".into(), missing);
        safety.poll_history(true).await.unwrap();
        assert!(safety.history_pending.records.lock().await.is_empty());
        let records = crate::history::query(
            &dir.path().join("history"),
            &crate::history::Filter::default(),
        )
        .await
        .unwrap();
        assert_eq!(records.len(), 2);
        assert!(records
            .iter()
            .all(|r| r.outcome == "unresolved_after_restart"));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        safety.flush_history().await;
    }
    #[tokio::test]
    async fn idle_pause_and_resume_and_busy_clear_are_refused_without_actions() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        assert!(
            matches!(safety.pause("one").await, Err(Error::NotSent(message))
            if message == "Printer is not printing. Read fresh status.")
        );
        assert!(
            matches!(safety.resume("one").await, Err(Error::NotSent(message))
            if message == "Printer readiness is unknown or attention is required. Read fresh status before resuming.")
        );
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        assert!(
            matches!(safety.clear("one").await, Err(Error::Refused(message))
            if message == "one is not idle. Wait before acknowledging its bed.")
        );
        assert!(
            matches!(safety.resume("one").await, Err(Error::NotSent(message))
            if message == "Printer readiness is unknown or attention is required. Read fresh status before resuming.")
        );
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.job("job0").await.unwrap().state, JobState::Printing);
    }

    #[tokio::test]
    async fn failed_status_read_withdraws_clearance() {
        let safety = Safety::new(Arc::new(BlockingStart::new()));
        {
            let mut state = safety.state.lock().await;
            state.cleared.insert("missing".into(), true);
            state
                .clearance
                .insert("missing".into(), (Duration::ZERO, Duration::ZERO));
        }
        assert!(matches!(
            safety.printer("missing").await,
            Err(Error::Unavailable)
        ));
        let state = safety.state.lock().await;
        assert_eq!(state.cleared.get("missing"), Some(&false));
        assert!(!state.clearance.contains_key("missing"));
    }
    #[tokio::test]
    async fn checklist_summary_and_output_failures_are_specific() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let mut report = crate::check::read(&*backend, "one", None).await.unwrap();
        report.reads[0].elapsed_ms = 12;
        report.reads[1].elapsed_ms = 4001;
        report.reads[1].within_budget = false;
        report.reads[1].status.nozzle_temperature = Some(201.5);
        report.reads[1].status.bed_temperature = Some(60.0);
        report.estimate_present = Some(false);
        assert_eq!(report.summary(), "Read-only check: one\nRead 1: idle; nozzle not reported, bed not reported; 12 ms / 4000 ms: within budget\nRead 2: idle; nozzle 201.5 C, bed 60 C; 4001 ms / 4000 ms: over budget; check connectivity\nStable state mapping: true\nPreparation only; estimate present: false. Nothing uploaded or started.\n");
        report.estimate_present = None;
        assert!(!report.summary().contains("Preparation only"));
        let file = dir.path().join("occupied");
        std::fs::write(&file, b"keep").unwrap();
        assert_eq!(
            crate::check::read(&*backend, "one", Some(&file))
                .await
                .err()
                .unwrap()
                .to_string(),
            "Cannot create status output folder. Check its permissions."
        );
        let out = dir.path().join("status");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(out.join("one-1.json"), b"keep").unwrap();
        assert_eq!(
            crate::check::read(&*backend, "one", Some(&out))
                .await
                .err()
                .unwrap()
                .to_string(),
            "Cannot save status read. Choose a fresh output folder."
        );
        assert_eq!(std::fs::read(out.join("one-1.json")).unwrap(), b"keep");
        assert!(!out.join("one-2.json").exists());
        assert_eq!(
            crate::check::read(&*backend, "missing", None)
                .await
                .err()
                .unwrap()
                .to_string(),
            Error::NotFound.to_string()
        );
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        drop(safety);
    }

    // Hold the actual safety storage path before its write, with Start owning
    // the state mutex. A backend notification proves dispatch before release;
    // waiting only for the wrapper's reply would miss this ordering guarantee.
    #[tokio::test]
    async fn stop_and_cancel_overtake_start_checkpoint_and_history_save() {
        for action in ["stop", "cancel_ready", "cancel_active"] {
            for hold_history in [false, true] {
                let (dir, safety, backend) = prepared(&["one"]).await;
                let safety = Arc::new(
                    safety
                        .with_store(dir.path().join("safety.json"))
                        .with_history(dir.path().join("history")),
                );
                let history = safety.history_write_hook();
                if hold_history {
                    history.block.store(true, Ordering::SeqCst);
                    let mut records = safety.history_pending.records.lock().await;
                    records.insert("job0".into(), pending_record("one", "job0", false));
                    safety.checkpoint_history(&records);
                    drop(records);
                    timeout(Duration::from_secs(30), history.entered.notified())
                        .await
                        .unwrap();
                }
                let hook = safety.checkpoint_hook.clone();
                hook.block.store(true, Ordering::SeqCst);
                let start = tokio::spawn({
                    let safety = safety.clone();
                    async move { safety.start("job0").await }
                });
                timeout(Duration::from_secs(30), hook.entered.notified())
                    .await
                    .unwrap();
                if action == "cancel_active" {
                    let mut jobs = backend.jobs.lock().await;
                    let mut active = jobs["job0"].clone();
                    active.id = "active".into();
                    active.state = JobState::Printing;
                    jobs.insert("active".into(), active);
                }
                let control = tokio::spawn({
                    let safety = safety.clone();
                    async move {
                        if action == "stop" {
                            safety.stop("one", "", "", None).await.map(|_| ())
                        } else {
                            safety
                                .cancel(if action == "cancel_active" {
                                    "active"
                                } else {
                                    "job0"
                                })
                                .await
                                .map(|_| ())
                        }
                    }
                });
                timeout(Duration::from_secs(30), backend.controls_sent.acquire())
                    .await
                    .unwrap()
                    .unwrap()
                    .forget();
                assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
                assert!(hook.waiting.load(Ordering::SeqCst));
                hook.release.notify_one();
                assert!(matches!(
                    timeout(Duration::from_secs(30), start)
                        .await
                        .unwrap()
                        .unwrap(),
                    Err(Error::Refused(message)) if message == "Stop requires another bed check. Check the bed, then confirm it is clear."
                ));
                timeout(Duration::from_secs(30), control)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
                if hold_history {
                    assert!(history.waiting.load(Ordering::SeqCst));
                    history.release.notify_one();
                }
                timeout(Duration::from_secs(30), safety.flush_history())
                    .await
                    .unwrap();
            }
        }
    }

    // The real router must get past confirmation validation before either
    // backend control can overtake a Start checkpoint.
    #[tokio::test]
    async fn stop_and_cancel_dispatch_with_fleet_uploads_and_stalled_history() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
        };
        async fn send(
            addr: std::net::SocketAddr,
            mut request: Request<Body>,
        ) -> Result<axum::response::Response, std::convert::Infallible> {
            request
                .headers_mut()
                .insert("host", "127.0.0.1".parse().unwrap());
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
                    .await
                    .unwrap();
            tokio::spawn(async move {
                let _ = connection.await;
            });
            let reply = sender.send_request(request).await.unwrap();
            let (parts, body) = reply.into_parts();
            let bytes = axum::body::to_bytes(Body::new(body), 1 << 20)
                .await
                .unwrap();
            Ok(axum::response::Response::from_parts(
                parts,
                Body::from(bytes),
            ))
        }

        async fn challenge(
            app: &std::net::SocketAddr,
            action: &str,
            printer: &str,
            job: Option<&str>,
        ) -> String {
            let reply = send(
                *app,
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/confirmations")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"action":action,"printer":printer,"job":job})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(reply.status(), StatusCode::CREATED);
            let bytes = axum::body::to_bytes(reply.into_body(), 65536)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
                .as_str()
                .unwrap()
                .into()
        }
        fn request(path: &str, confirmation: &str, token: char) -> Request<Body> {
            Request::builder()
                .method("POST")
                .uri(format!("{path}?confirmation={confirmation}"))
                .header("Plugin-Confirmation", token.to_string().repeat(64))
                .body(Body::empty())
                .unwrap()
        }

        let dir = tempfile::tempdir().unwrap();
        let mut raw = BlockingStart::new();
        raw.fleet.extend((2..20).map(|n| format!("printer{n}")));
        let raw = Arc::new(raw);
        let (app, safety) = crate::server::router_with_shutdown(
            raw.clone(),
            crate::server::ServerConfig {
                storage: crate::server::StorageConfig {
                    data_dir: dir.path().into(),
                    min_free: 0,
                    uploads: 2,
                    ..Default::default()
                },
                clock: Arc::new(FixedClock(Duration::ZERO)),
                ..Default::default()
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let service = app.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, service).await.unwrap();
        });
        let app = addr;
        // Initialize the service before creating its reviewed jobs.
        let reply = send(
            app,
            Request::builder()
                .uri("/api/v1/printers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let input = dir.path().join("reviewed.3mf");
        tokio::fs::write(&input, b"synthetic reviewed bytes")
            .await
            .unwrap();
        for (id, printer) in [("job0", "one"), ("job1", "two")] {
            safety
                .prepare(id, &input, printer, Options::default())
                .await
                .unwrap();
        }
        let start_confirmation = challenge(&app, "start", "one", Some("job0")).await;
        let cancel_confirmation = challenge(&app, "cancel", "two", Some("job1")).await;
        let mut active = raw.job("job0").await.unwrap();
        active.id = "active".into();
        active.state = JobState::Printing;
        raw.jobs
            .lock()
            .await
            .insert("active".into(), active.clone());
        let stop_confirmation = challenge(&app, "stop", "one", None).await;
        raw.jobs.lock().await.remove("active");

        let mut uploads = Vec::new();
        let entered = Arc::new(Semaphore::new(0));
        for _ in 0..2 {
            let entered = entered.clone();
            let body = Body::from_stream(futures_util::stream::unfold(false, move |sent| {
                let entered = entered.clone();
                async move {
                    if sent {
                        entered.add_permits(1);
                        std::future::pending::<()>().await;
                    }
                    Some((
                        Ok::<_, std::io::Error>(bytes::Bytes::from_static(
                            b"unfinished synthetic upload",
                        )),
                        true,
                    ))
                }
            }));
            uploads.push(tokio::spawn(send(
                app,
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/jobs?printer=one")
                    .header("content-type", "model/3mf")
                    .body(body)
                    .unwrap(),
            )));
        }
        timeout(Duration::from_secs(30), entered.acquire_many(2))
            .await
            .unwrap()
            .unwrap()
            .forget();

        timeout(Duration::from_secs(30), async {
            loop {
                let mut entries = tokio::fs::read_dir(dir.path()).await.unwrap();
                let mut receiving = 0;
                while let Some(entry) = entries.next_entry().await.unwrap() {
                    if let Ok(metadata) = tokio::fs::metadata(entry.path().join("input.3mf")).await
                    {
                        if metadata.len() > 0 {
                            receiving += 1;
                        }
                    }
                }
                if receiving == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let permits = safety
            .history_tasks
            .clone()
            .acquire_many_owned(64)
            .await
            .unwrap();
        let history = safety.history_write_hook();
        history.block.store(true, Ordering::SeqCst);
        for n in 0..70 {
            let id = format!("ending{n}");
            let mut job = active.clone();
            job.id = id.clone();
            job.state = JobState::Done;
            raw.jobs.lock().await.insert(id.clone(), job.clone());
            safety
                .history_pending
                .records
                .lock()
                .await
                .insert(id.clone(), pending_record("one", &id, true));
            safety.record_job_best_effort(&job);
        }
        {
            let records = safety.history_pending.records.lock().await;
            safety.checkpoint_history(&records);
        }
        timeout(Duration::from_secs(30), history.entered.notified())
            .await
            .unwrap();
        let hook = safety.checkpoint_hook.clone();
        hook.block.store(true, Ordering::SeqCst);
        let start = tokio::spawn(send(
            app,
            request("/api/v1/jobs/job0/start", &start_confirmation, 'a'),
        ));
        timeout(Duration::from_secs(30), hook.entered.notified())
            .await
            .unwrap();
        raw.jobs.lock().await.insert("active".into(), active);
        let mut polls = Vec::new();
        for _ in 0..20 {
            polls.push(tokio::spawn(async move {
                loop {
                    let reply = send(
                        app,
                        Request::builder()
                            .uri("/api/v1/printers")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(reply.status(), StatusCode::OK);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }));
        }
        let began = tokio::time::Instant::now();
        let stop = tokio::spawn(send(
            app,
            request("/api/v1/printers/one/stop", &stop_confirmation, 'b'),
        ));
        let cancel = tokio::spawn(send(
            app,
            request("/api/v1/jobs/job1/cancel", &cancel_confirmation, 'c'),
        ));
        timeout(Duration::from_secs(1), raw.controls_sent.acquire_many(2))
            .await
            .unwrap()
            .unwrap()
            .forget();
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(hook.waiting.load(Ordering::SeqCst));
        assert!(history.waiting.load(Ordering::SeqCst));
        assert!(uploads.iter().all(|task| !task.is_finished()));
        assert_eq!(raw.calls.load(Ordering::SeqCst), 0);
        hook.release.notify_one();
        let reply = timeout(Duration::from_secs(30), start)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(reply.status(), StatusCode::CONFLICT);
        for task in [stop, cancel] {
            assert_eq!(
                timeout(Duration::from_secs(30), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
        }
        for id in ["job0", "job1"] {
            assert!(safety.start(id).await.is_err());
        }
        let mut controls = raw.controls.lock().await.clone();
        controls.sort();
        assert_eq!(
            controls,
            vec![
                ("cancel".into(), "two".into()),
                ("stop".into(), "one".into())
            ]
        );
        assert_eq!(raw.calls.load(Ordering::SeqCst), 0);
        for task in polls {
            task.abort();
            let _ = task.await;
        }
        for task in uploads {
            task.abort();
            let _ = task.await;
        }
        server.abort();
        let _ = server.await;
        history.release.notify_one();
        drop(permits);
        timeout(Duration::from_secs(30), safety.flush_history())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cancelled_start_and_failed_checkpoint_send_nothing() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        safety.stops.lock().await.insert("job0".into(), 1);
        assert!(
            matches!(safety.start("job0").await, Err(Error::Refused(message)) if message == "Start was cancelled. Prepare a new job.")
        );
        safety.stops.lock().await.clear();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"keep").unwrap();
        assert_eq!(
            safety.save(&blocker.join("state")).await.unwrap_err(),
            "Cannot save safety state."
        );
        let safety = safety.with_store(blocker.join("state"));
        assert!(matches!(safety.start("job0").await, Err(Error::NotSaved)));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
        assert_eq!(backend.job("job0").await.unwrap().state, JobState::Ready);
    }

    #[tokio::test]
    async fn accepted_clear_forget_and_backend_pause_are_forwarded() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        assert_eq!(safety.controls("one"), backend.controls("one"));
        safety.clear("one").await.unwrap();
        assert_eq!(backend.actions.load(Ordering::SeqCst), 1);
        assert_eq!(safety.state.lock().await.cleared.get("one"), Some(&true));
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Printing;
        assert!(matches!(safety.pause("one").await, Err(Error::Busy)));
        assert_eq!(backend.actions.load(Ordering::SeqCst), 2);
        backend.jobs.lock().await.get_mut("job0").unwrap().state = JobState::Paused;
        assert!(matches!(safety.resume("one").await, Err(Error::Busy)));
        assert_eq!(backend.actions.load(Ordering::SeqCst), 3);
        safety.forget("job0").await.unwrap();
        assert!(matches!(backend.job("job0").await, Err(Error::NotFound)));
        assert!(!safety.state.lock().await.reviews.contains_key("job0"));
    }

    #[tokio::test]
    async fn deferred_started_history_and_inflight_stop_reconcile() {
        let (dir, safety, backend) = prepared(&["one"]).await;
        let safety = safety.with_history(dir.path().into());
        safety
            .prepare(
                "job0",
                &dir.path().join("reviewed.3mf"),
                "one",
                Options::default(),
            )
            .await
            .unwrap();
        let records = safety.history_pending.records.lock().await;
        let start = spawn_start(&safety, "job0");
        backend.wait_for_start().await;
        safety.stops.lock().await.insert("job0".into(), 1);
        backend.release.add_permits(1);
        let result = start.await.unwrap().unwrap();
        assert_eq!(result.state, JobState::Cancelled);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        drop(records);
        safety.flush_history().await;
        let records = crate::history::query(dir.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, "cancelled");
        assert!(records[0].started_at.is_some());
    }
    #[tokio::test]
    async fn failed_fleet_status_removes_all_bed_acknowledgements() {
        let (_dir, safety, backend) = prepared(&["one"]).await;
        safety.clear("one").await.unwrap();
        backend.fail_status.store(true, Ordering::SeqCst);
        assert!(matches!(safety.printers().await, Err(Error::Unavailable)));
        assert!(safety.state.lock().await.cleared.is_empty());
        assert!(safety.state.lock().await.clearance.is_empty());
        assert!(matches!(
            safety.start("job0").await,
            Err(Error::Unavailable)
        ));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.actions.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod state_parser_tests {
    use super::*;
    #[test]
    fn fuzz_receipt_damage_and_matching() {
        let start = Some("2026-12-01T00:00:00Z");
        for bytes in [
            b"".as_slice(),
            b"{",
            b"null",
            br#"{"name":"part.gcode","sent_at":"damaged"}"#,
            br#"{"name":false,"sent_at":"2026-12-01T00:00:00Z"}"#,
        ] {
            fuzz_stop_receipt(bytes);
            assert!(!receipt_matches(bytes, Some("part.gcode"), start));
        }
        let bytes = br#"{"name":"part.gcode","sent_at":"2026-12-01T00:00:00Z","future":true}"#;
        fuzz_stop_receipt(bytes);
        assert!(receipt_matches(bytes, Some("part.gcode"), start));
        assert!(!receipt_matches(bytes, Some("other"), start));
        assert!(!receipt_matches(
            bytes,
            Some("part.gcode"),
            Some("2026-12-02T00:00:00Z")
        ));
        assert!(!receipt_matches(bytes, Some("part.gcode"), Some("damaged")));
        assert!(!receipt_matches(
            &vec![b' '; (16 << 20) + 1],
            Some("part.gcode"),
            start
        ));
    }

    #[test]
    fn fuzz_stop_required_damage_and_compatibility() {
        for bytes in [
            br#"{"reviews":{},"stop_required":false}"#.as_slice(),
            br#"{"reviews":{},"stop_required":[null]}"#,
            br#"{"reviews":{},"stop_required":["one""#,
        ] {
            fuzz_safety(bytes);
            assert!(parse_safety(bytes).is_err());
        }
        for bytes in [
            br#"{"reviews":{}}"#.as_slice(),
            br#"{"reviews":{},"stop_required":["one"],"future":true}"#,
        ] {
            fuzz_safety(bytes);
            assert!(parse_safety(bytes).is_ok());
        }
    }

    #[test]
    fn malformed_state_messages() {
        for bytes in [
            b"{".as_slice(),
            b"false",
            b"{\"version\":999}",
            &vec![b' '; (16 << 20) + 1],
        ] {
            let result = parse_safety(bytes);
            assert_eq!(result.err().unwrap(), "Cannot read safety.json. Check the private data folder and restore a valid backup.");
        }
    }
}

#[cfg(test)]
mod damage_regressions {
    use super::*;
    #[test]
    fn damaged_clearance_state_fails_closed() {
        for bytes in [b"{".to_vec(), b"false".to_vec(), Vec::new()] {
            assert!(parse_safety(&bytes).is_err());
        }
        for wrong_type in [false, true] {
            let mut value = serde_json::to_value(State::default()).unwrap();
            assert!(parse_safety(&serde_json::to_vec(&value).unwrap()).is_ok());
            if wrong_type {
                value["reviews"] = serde_json::json!(false);
            } else {
                value["future"] = serde_json::json!(true);
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            assert_eq!(parse_safety(&bytes).is_err(), wrong_type);
        }
    }
}

#[cfg(test)]
mod windows_replacement_tests {
    use super::*;
    use std::io::Read as _;

    #[tokio::test]
    async fn open_state_reader_sees_complete_old_snapshot_during_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let old = br#"{"generation":1}"#;
        let new = br#"{"generation":2}"#;
        write_state(&path, old).await.unwrap();
        let mut reader = std::fs::File::open(&path).unwrap();
        let result = write_state(&path, new).await;
        let mut held = Vec::new();
        reader.read_to_end(&mut held).unwrap();
        assert_eq!(held, old);
        if result.is_ok() {
            assert_eq!(read_state(&path).await.unwrap(), new);
        } else {
            // A host may deny replacement of an open file. It must retain the old state.
            assert_eq!(read_state(&path).await.unwrap(), old);
        }
        drop(reader);
        write_state(&path, new).await.unwrap();
        assert_eq!(read_state(&path).await.unwrap(), new);
    }
}

#[cfg(test)]
crate::stack_all::state_lock_test!();
