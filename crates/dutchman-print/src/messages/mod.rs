//! Isolated, bounded phone-message delivery from print history and attention changes.
//!
//! The history journal is the source for ended jobs, and `the message position file` keeps how far it has
//! been announced. This runs in its own tasks and takes no lock that a machine action uses,
//! so nothing here can delay or fail a print, Stop, Cancel or shutdown.
use crate::backend::{Backend, Printer, PrinterState};
use crate::history::{self, Record};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};

use std::sync::{Arc, Weak};
use std::time::Duration;

/// Events that may wait for one destination.
const QUEUE: usize = 100;
/// How long one read of every printer may take before it is given up.
const STATUS_LIMIT: Duration = Duration::from_secs(15);

pub mod cli;
mod io;
mod policy;
mod preview;
mod settings;
mod transport;
pub use settings::{Config, Summary};
#[derive(Clone)]
pub struct Settings {
    config: Config,
    printers: HashMap<String, String>,
}
impl Settings {
    pub fn from_config(config: &crate::config::Config) -> Vec<Self> {
        config
            .messages
            .iter()
            .cloned()
            .map(|entry| Self {
                config: entry,
                printers: config
                    .printers
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect(),
            })
            .collect()
    }
}

/// Bounded, private metadata for one phone message.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Event {
    event: String,
    printer_id: String,
    printer_name: String,
    job_name: Option<String>,
    outcome: String,
    time: String,
    #[serde(default)]
    duration_seconds: Option<u64>,
    #[serde(default)]
    job_id: Option<String>,
}

/// The last journal record looked at.
#[derive(Clone, Deserialize, Serialize)]
struct Seen {
    key: String,
    at: String,
}

#[derive(Deserialize, Serialize)]
struct Saved {
    seen: Seen,
    #[serde(default)]
    queue_active: Option<bool>,
    /// Whether each printer last needed attention.
    #[serde(default)]
    attention: BTreeMap<String, bool>,
    /// Events whose program has not been started.
    #[serde(default)]
    waiting: Vec<Event>,
}

pub(crate) fn valid_saved(bytes: &[u8], suffix: &str) -> bool {
    match suffix {
        ".rate" => policy::valid_saved(bytes),
        ".result" => matches!(bytes, b"sent" | b"failed"),
        "" => {
            bytes.len() <= 1 << 20
                && serde_json::from_slice::<Saved>(bytes).is_ok_and(|saved| {
                    history::parse_time(&saved.seen.at).is_ok()
                        && saved.waiting.len() <= QUEUE
                        && saved.attention.len() <= crate::config::MAX_PRINTERS
                })
        }
        _ => false,
    }
}

#[derive(Deserialize)]
struct QueueRow {
    target: String,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    running: bool,
    dropped: bool,
}

struct Progress {
    seen: Seen,
    queue_active: Option<bool>,
    attention: BTreeMap<String, bool>,
    queues: BTreeMap<String, Queue>,
}

pub(crate) struct Notifier {
    settings: Settings,
    root: PathBuf,
    life: Option<Weak<dyn Backend>>,
    progress: std::sync::Mutex<Progress>,
    /// Keeps saves in order. Only this module's tasks wait for it.
    saving: tokio::sync::Mutex<()>,
    save_failed: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    logged: std::sync::Mutex<Vec<String>>,
}

/// Starts announcing beside the service. The tasks end when the backend is dropped.
pub(crate) fn start(
    settings: Settings,
    root: PathBuf,
    backend: &Arc<dyn Backend>,
    interval: Duration,
) -> Arc<Notifier> {
    // Taken before anything else can add a record: the first start announces only later ones.
    let mut notifier = Notifier::new(settings, root);
    notifier.life = Some(Arc::downgrade(backend));
    let notifier = Arc::new(notifier);
    let (task, backend) = (notifier.clone(), Arc::downgrade(backend));
    tokio::spawn(async move {
        tokio::select! {
        _ = until_gone(Some(&backend)) => {},
        _ = async {
        task.restore().await;
        // A slow printer must not hold back jobs that ended on the others.
        tokio::join!(
            task.watch_history(&backend, interval),
            task.watch_attention(&backend, interval),
            task.watch_queue(&backend, interval)
        );
        } => {}
        }
    });
    notifier
}

impl Notifier {
    fn new(settings: Settings, root: PathBuf) -> Self {
        Self {
            settings,
            root,
            life: None,
            progress: std::sync::Mutex::new(Progress {
                queue_active: None,
                seen: Seen {
                    key: String::new(),
                    at: history::now(),
                },
                attention: BTreeMap::new(),
                queues: BTreeMap::new(),
            }),
            saving: tokio::sync::Mutex::new(()),
            save_failed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            logged: std::sync::Mutex::default(),
        }
    }

    // Never held across an await.
    fn progress(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn log(&self, message: &str) {
        log_line!("{message}");
        #[cfg(test)]
        self.logged.lock().unwrap().push(message.into());
    }

    fn wants(&self, event: &str) -> bool {
        self.settings.config.events.iter().any(|e| e == event)
    }

    async fn restore(self: &Arc<Self>) {
        let saved = match io::read(
            &self.root.join(self.settings.config.state_file()),
            1 << 20,
            false,
        )
        .await
        {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)
                .ok()
                .filter(|saved| {
                    history::parse_time(&saved.seen.at).is_ok()
                        && saved.waiting.len() <= QUEUE
                        && saved.attention.len() <= crate::config::MAX_PRINTERS
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.save().await;
                return;
            }
            Err(_) => None,
        };
        let Some(saved) = saved else {
            self.log("Cannot read the message position file, so prints that ended before now are not announced. Check the private data folder; printing is not affected.");
            self.save().await;
            return;
        };
        {
            let mut progress = self.progress();
            progress.seen = saved.seen;
            progress.queue_active = saved.queue_active;
            if self.wants("attention") {
                progress.attention = saved.attention;
                progress
                    .attention
                    .retain(|id, _| self.settings.printers.contains_key(id));
            }
        }
        for event in saved.waiting.into_iter().take(QUEUE) {
            self.push(event);
        }
        self.run_waiting();
    }

    /// Queues one event without taking any lock used by machine actions.
    fn push(&self, event: Event) {
        let dropped = self.push_in(&mut self.progress(), event);
        if dropped {
            self.log_drop();
        }
    }

    fn log_drop(&self) {
        self.log("Too many messages are waiting, so the oldest are dropped. Check that the message service is reachable.");
    }

    fn push_in(&self, progress: &mut Progress, mut event: Event) -> bool {
        event.printer_name = history::label(&event.printer_name);
        event.job_name = event.job_name.as_deref().map(history::label);
        event.outcome = history::label(&event.outcome);
        if !self.wants(&event.event)
            || (!self.settings.printers.contains_key(&event.printer_id)
                && !(event.event == "queue_empty"
                    && event.printer_id.is_empty()
                    && self.settings.config.printer.is_none()))
            || self
                .settings
                .config
                .printer
                .as_deref()
                .is_some_and(|id| id != event.printer_id)
        {
            return false;
        }
        let queue = progress.queues.entry("messages".into()).or_default();
        let full = queue.events.len() >= QUEUE;
        if full {
            queue.events.pop_front();
        }
        queue.events.push_back(event);
        full && !std::mem::replace(&mut queue.dropped, true)
    }

    /// Starts at most one delivery worker for this destination.
    fn run_waiting(self: &Arc<Self>) {
        let mut ready = Vec::new();
        for (id, queue) in &mut self.progress().queues {
            if !queue.running && !queue.events.is_empty() {
                queue.running = true;
                ready.push(id.clone());
            }
        }
        for id in ready {
            let notifier = self.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = until_gone(notifier.life.as_ref()) => {},
                    _ = notifier.work(&id) => {},
                }
            });
        }
    }

    async fn work(&self, queue_id: &str) {
        loop {
            {
                let mut progress = self.progress();
                let Some(queue) = progress.queues.get_mut(queue_id) else {
                    return;
                };
                if queue.events.is_empty() {
                    queue.running = false;
                    queue.dropped = false;
                    return;
                }
            }
            if !policy::wait(&self.settings.config, &self.root).await {
                self.log("Cannot save the message rate limit, so messages are paused. Check the private data folder; printing is not affected.");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            let batch = self.take_batch(queue_id);
            let Some((mut event, count)) = batch else {
                continue;
            };
            if count > 1 {
                event.outcome = format!("{count} collected events; latest: {}", event.outcome);
            }
            // Never send unless the consumed position is durable. A crash may lose an event,
            // but cannot replay a delivery simply because a state save failed.
            if !self.save().await {
                continue;
            }
            if let Err(message) = self.run(&event).await {
                self.log(&message);
            }
        }
    }

    fn take_batch(&self, id: &str) -> Option<(Event, usize)> {
        let mut progress = self.progress();
        let queue = progress.queues.get_mut(id)?;
        let count = queue.events.len();
        let last = queue.events.pop_back()?;
        queue.events.clear();
        Some((last, count))
    }

    async fn save(&self) -> bool {
        use std::sync::atomic::Ordering;
        let _saving = self.saving.lock().await;
        let bytes = {
            let progress = self.progress();
            serde_json::to_vec(&Saved {
                seen: progress.seen.clone(),
                queue_active: progress.queue_active,
                attention: progress.attention.clone(),
                waiting: progress
                    .queues
                    .values()
                    .flat_map(|queue| queue.events.iter().cloned())
                    .collect(),
            })
        };
        let saved = match bytes {
            Ok(bytes) => io::write(&self.root.join(self.settings.config.state_file()), &bytes)
                .await
                .is_ok(),
            Err(_) => false,
        };
        if !self.save_failed.swap(!saved, Ordering::Relaxed) && !saved {
            self.log("Cannot save the message position file, so a restart may repeat a notification. Check the private data folder; printing is not affected.");
        }
        saved
    }

    async fn run(&self, event: &Event) -> Result<(), String> {
        if self
            .settings
            .config
            .printer
            .as_deref()
            .is_some_and(|id| id != event.printer_id)
        {
            return Ok(());
        }
        let text = format!(
            "{}: {}. File: {}. Reason: {}.",
            if event.printer_id.is_empty() {
                "All printers".into()
            } else {
                history::label(&event.printer_name)
            },
            event.event,
            event.job_name.as_deref().unwrap_or("unknown"),
            event.outcome
        );
        let text = format!(
            "{text} Duration: {} seconds.",
            event
                .duration_seconds
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into())
        );
        let picture =
            preview::load(&self.settings.config, &self.root, event.job_id.as_deref()).await;
        let result =
            transport::send_picture(&self.settings.config, &text, picture.as_deref()).await;
        record_result(&self.settings.config, &self.root, result.is_ok()).await;
        result.map_err(String::from)
    }

    async fn watch_queue(self: &Arc<Self>, backend: &Weak<dyn Backend>, interval: Duration) {
        if !self.wants("queue_empty") {
            return;
        }
        while backend.strong_count() > 0 {
            if let Ok(bytes) = io::read(&self.root.join("queue.json"), 16 << 20, false).await {
                if let Ok(rows) = io::run(move || {
                    serde_json::from_slice::<Vec<QueueRow>>(&bytes).map_err(std::io::Error::other)
                })
                .await
                {
                    if self.take_queue(&rows) {
                        self.save().await;
                        self.run_waiting();
                    }
                }
            }
            tokio::time::sleep(interval).await;
        }
    }

    fn take_queue(&self, rows: &[QueueRow]) -> bool {
        if rows.len() > 10000 {
            return false;
        }
        let active = rows.iter().any(|row| {
            self.settings
                .config
                .printer
                .as_ref()
                .is_none_or(|id| id == &row.target)
        });
        let mut progress = self.progress();
        let before = progress.queue_active.replace(active);
        let dropped = if before == Some(true) && !active {
            let (id, name) = match self.settings.config.printer.as_ref() {
                Some(id) => (
                    id.clone(),
                    self.settings
                        .printers
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| "Printer".into()),
                ),
                None => (String::new(), "All printers".into()),
            };
            self.push_in(
                &mut progress,
                Event {
                    event: "queue_empty".into(),
                    printer_id: id,
                    printer_name: name,
                    job_name: None,
                    outcome: "queue has no waiting entries".into(),
                    time: history::now(),
                    duration_seconds: None,
                    job_id: None,
                },
            )
        } else {
            false
        };
        drop(progress);
        if dropped {
            self.log_drop();
        }
        before != Some(active)
    }

    async fn watch_history(self: &Arc<Self>, backend: &Weak<dyn Backend>, interval: Duration) {
        let path = self.root.join("history.jsonl");
        let mut last = None;
        let mut failed = false;
        while backend.strong_count() > 0 {
            let stamp_path = path.clone();
            let stamp = io::run(move || std::fs::metadata(stamp_path))
                .await
                .ok()
                .map(|file| (file.len(), file.modified().ok()));
            // Read the journal only when it changed.
            if stamp.is_some() && stamp != last {
                match read_history(&self.root).await {
                    Ok(records) => {
                        // A failed read is tried again, though the file stays as it is.
                        last = stamp;
                        failed = false;
                        if self.take_records(&records) {
                            self.save().await;
                            self.run_waiting();
                        }
                    }
                    Err(_) => {
                        if !std::mem::replace(&mut failed, true) {
                            self.log("Cannot read print history, so ended prints are not announced. Check history.jsonl in the private data folder; printing is not affected.");
                        }
                    }
                }
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Queues what the journal gained since the last look. False when it gained nothing.
    fn take_records(&self, records: &[Record]) -> bool {
        let mut progress = self.progress();
        let new = after(records, &progress.seen);
        let Some(last) = new.last() else {
            return false;
        };
        let mut dropped = false;
        for record in &new {
            let Some((event, outcome)) = classify(record) else {
                continue;
            };
            let Some(name) = self.settings.printers.get(&record.printer) else {
                continue;
            };
            dropped |= self.push_in(
                &mut progress,
                Event {
                    event: event.into(),
                    printer_id: record.printer.clone(),
                    printer_name: name.clone(),
                    job_name: record.job_name.as_deref().map(history::label),
                    outcome: outcome.into(),
                    time: record.ended_at.clone(),
                    duration_seconds: record.duration_seconds,
                    job_id: record.job_id.clone(),
                },
            );
        }
        progress.seen = Seen {
            key: key(last),
            at: last.ended_at.clone(),
        };
        drop(progress);
        if dropped {
            self.log_drop();
        }
        true
    }

    async fn watch_attention(self: &Arc<Self>, backend: &Weak<dyn Backend>, interval: Duration) {
        if !self.wants("attention") {
            return;
        }
        // The backend is read directly: the shared bed check must not see these reads.
        while let Some(printers) = backend.upgrade() {
            let reports = tokio::time::timeout(STATUS_LIMIT, printers.printers()).await;
            drop(printers);
            if let Ok(Ok(reports)) = reports {
                if self.take_reports(&reports) {
                    self.save().await;
                    self.run_waiting();
                }
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Queues printers that began to need attention. False when nothing changed.
    fn take_reports(&self, reports: &[Printer]) -> bool {
        let mut changed = false;
        for report in reports {
            let needed = match report.state {
                // Nothing is known, so the next answer is compared with the one before.
                PrinterState::Offline => continue,
                PrinterState::Attention | PrinterState::Error => true,
                _ => false,
            };
            let Some(name) = self.settings.printers.get(&report.id) else {
                continue;
            };
            let before = self.progress().attention.insert(report.id.clone(), needed);
            changed |= before != Some(needed);
            // The first answer ever is where changes are counted from.
            if needed && before == Some(false) {
                self.push(Event {
                    event: "attention".into(),
                    printer_id: report.id.clone(),
                    printer_name: name.clone(),
                    job_name: report.job_name.as_deref().map(history::label),
                    outcome: report.state.to_string(),
                    time: history::now(),
                    duration_seconds: None,
                    job_id: None,
                });
            }
        }
        changed
    }
}

/// The event and outcome for a record, or None when no print ended.
fn classify(record: &Record) -> Option<(&'static str, &'static str)> {
    match record.outcome.as_str() {
        "done" => Some(("done", "done")),
        "failed" => Some(("failed", "failed")),
        "stopped" => Some(("stopped", "stopped")),
        // A job cancelled before Start never printed.
        "cancelled" if record.started_at.is_some() => Some(("stopped", "cancelled")),
        // Nobody knows how these ended, so someone has to look.
        "ended" => Some(("attention", "ended")),
        "unresolved_after_restart" => Some(("attention", "unresolved_after_restart")),
        _ => None,
    }
}

fn key(record: &Record) -> String {
    // The history rewrites "cancelled" to "stopped" in place when it learns more about a Stop.
    // It is still the same record, so it keeps the same key.
    let outcome = match record.outcome.as_str() {
        "stopped" => "cancelled",
        outcome => outcome,
    };
    serde_json::to_vec(&(
        &record.printer,
        &record.job_id,
        &record.started_at,
        &record.ended_at,
        outcome,
    ))
    .map(|bytes| crate::safety::hash(&bytes))
    .unwrap_or_default()
}

fn after<'a>(records: &'a [Record], seen: &Seen) -> Vec<&'a Record> {
    let last = records
        .iter()
        .rposition(|record| record.ended_at == seen.at && key(record) == seen.key);
    if let Some(last) = last {
        return records.iter().skip(last.saturating_add(1)).collect();
    }
    // The first start, or the journal was removed or has since dropped that record.
    let Ok(at) = history::parse_time(&seen.at) else {
        return Vec::new();
    };
    records
        .iter()
        .filter(|record| history::parse_time(&record.ended_at).is_ok_and(|time| time > at))
        .collect()
}

#[cfg(test)]
mod tests;

/// Same bounded JSONL journal as notify: incomplete trailing records wait for the next poll.
async fn read_history(root: &Path) -> Result<Vec<Record>, std::io::Error> {
    let bytes = match io::read(&root.join("history.jsonl"), 32 << 20, false).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    io::run(move || {
        let mut records = Vec::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            if line.last() != Some(&b'\n') {
                break;
            }
            if line.len() > history::MAX_LINE || records.len() >= 10000 {
                return Err(std::io::Error::other("Message history limit"));
            }
            records.push(
                serde_json::from_slice(line)
                    .map_err(|_| std::io::Error::other("Message history invalid"))?,
            );
        }
        Ok(records)
    })
    .await
}

async fn until_gone(backend: Option<&Weak<dyn Backend>>) {
    let Some(backend) = backend else {
        return std::future::pending().await;
    };
    while backend.strong_count() > 0 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn record_result(config: &Config, root: &Path, sent: bool) -> bool {
    let label: &[u8] = if sent { b"sent" } else { b"failed" };
    io::write(&root.join(format!("{}.result", config.state_file())), label)
        .await
        .is_ok()
}
