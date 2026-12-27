//! Bounded detached reads and per-file retry delays. No service lock crosses disk I/O.
use super::io::{self, ReadError, ReadFile, Seen, Stamp};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

const READERS: usize = 4;
const IDLE: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(3);
const MAX_RETRY: Duration = Duration::from_secs(180);

pub(crate) struct Reading {
    stamp: Stamp,
    result: tokio::sync::oneshot::Receiver<Result<ReadFile, ReadError>>,
    progress: tokio::sync::watch::Receiver<Instant>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Reading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}
pub(crate) struct Retry {
    stamp: Stamp,
    reason: String,
    delay: Duration,
    next: Instant,
}
pub(crate) type Claims = Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>;
#[derive(Default)]
pub(crate) struct Pending {
    pub(crate) reads: BTreeMap<String, Reading>,
    pub resolved: Option<PathBuf>,
    pub state: Option<PathBuf>,
    pub claims: Option<(Claims, usize)>,
    pub(crate) retries: BTreeMap<String, Retry>,
    pub idle: Option<Duration>,
    pub retry: Option<Duration>,
}
impl Pending {
    pub fn claim(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some((claims, index)) = &self.claims {
            let mut claims = claims.lock().map_err(|_| {
                "Cannot check watched folder paths. Restart the service before importing again."
            })?;
            if claims.get(path).is_some_and(|owner| owner != index) {
                return Err(
                    "This folder is listed twice. Keep one entry and restart the service.".into(),
                );
            }
            claims.retain(|_, owner| owner != index);
            claims.insert(path.to_owned(), *index);
        }
        Ok(())
    }
    pub fn cancel_reads(&self) {
        for reading in self.reads.values() {
            reading.cancel.store(true, Ordering::SeqCst);
        }
    }
    pub fn retain(&mut self, files: &[Seen]) {
        self.retries.retain(|name, retry| {
            files
                .iter()
                .any(|f| &f.name == name && f.stamp == retry.stamp)
        });
        // A hung read still occupies its slot until the thread actually exits.
        for (name, reading) in &self.reads {
            if !files
                .iter()
                .any(|f| &f.name == name && f.stamp == reading.stamp)
            {
                reading.cancel.store(true, Ordering::SeqCst);
            }
        }
        self.reads.retain(|name, reading| {
            files.iter().any(|f| &f.name == name)
                || matches!(
                    reading.result.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                )
        });
    }
    pub fn waiting(&self, file: &Seen) -> Option<String> {
        self.retries
            .get(&file.name)
            .filter(|r| r.stamp == file.stamp && Instant::now() < r.next)
            .map(|r| r.reason.clone())
    }
    pub fn retry(&mut self, file: &Seen, reason: String) {
        let base = self.retry.unwrap_or(RETRY);
        let delay = self
            .retries
            .get(&file.name)
            .filter(|r| r.stamp == file.stamp)
            .map_or(base, |r| r.delay.saturating_mul(2).min(MAX_RETRY));
        self.retries.insert(
            file.name.clone(),
            Retry {
                stamp: file.stamp.clone(),
                reason,
                delay,
                next: Instant::now() + delay,
            },
        );
    }
    pub fn clear(&mut self, name: &str) {
        self.retries.remove(name);
    }
    pub fn read(
        &mut self,
        path: PathBuf,
        file: &Seen,
        limit: u64,
    ) -> Option<Result<ReadFile, ReadError>> {
        let reading = file.clone();
        self.start(file, move |progress, cancel| {
            io::read(&path, &reading, limit, progress, cancel)
        })
    }
    pub(crate) fn start(
        &mut self,
        file: &Seen,
        work: impl FnOnce(&tokio::sync::watch::Sender<Instant>, &AtomicBool) -> Result<ReadFile, ReadError>
            + Send
            + 'static,
    ) -> Option<Result<ReadFile, ReadError>> {
        if let Some(reading) = self.reads.get_mut(&file.name) {
            let outcome = match reading.result.try_recv() {
                Ok(_) if reading.stamp != file.stamp => {
                    Some(Err(ReadError::Temporary(io::CHANGED.into())))
                }
                Ok(_) if reading.cancel.load(Ordering::SeqCst) => {
                    Some(Err(ReadError::Temporary(io::SLOW.into())))
                }
                Ok(result) => Some(result),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    Some(Err(ReadError::Temporary(io::SLOW.into())))
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    if reading.progress.borrow().elapsed() >= self.idle.unwrap_or(IDLE) {
                        reading.cancel.store(true, Ordering::SeqCst);
                    }
                    None
                }
            };
            if outcome.is_some() {
                self.reads.remove(&file.name);
            }
            return outcome;
        }
        if self.reads.len() >= READERS {
            return None;
        }
        let (send, result) = tokio::sync::oneshot::channel();
        let (progress, receive) = tokio::sync::watch::channel(Instant::now());
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        if std::thread::Builder::new()
            .name("print-inbox-read".into())
            .spawn(move || {
                let answer = work(&progress, &stop);
                let _ = send.send(answer);
            })
            .is_err()
        {
            return Some(Err(ReadError::Temporary(io::SLOW.into())));
        }
        self.reads.insert(
            file.name.clone(),
            Reading {
                stamp: file.stamp.clone(),
                result,
                progress: receive,
                cancel,
            },
        );
        None
    }
    pub fn read_reason(&self, name: &str) -> String {
        if self
            .reads
            .get(name)
            .is_some_and(|r| r.cancel.load(Ordering::SeqCst))
        {
            io::SLOW.into()
        } else {
            "Waiting for the file to finish reading. Other files can still be queued.".into()
        }
    }
    #[cfg(test)]
    pub fn retry_delay(&self, name: &str) -> Option<Duration> {
        self.retries.get(name).map(|r| r.delay)
    }
    #[cfg(test)]
    pub fn active(&self) -> bool {
        !self.reads.is_empty()
    }
}
