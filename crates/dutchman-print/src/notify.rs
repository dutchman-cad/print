//! Runs the configured program when a print ends or a printer needs attention.
//!
//! The history journal is the source for ended jobs, and `notify.json` keeps how far it has
//! been announced. This runs in its own tasks and takes no lock that a machine action uses,
//! so nothing here can delay or fail a print, Stop, Cancel or shutdown.
use crate::backend::{Backend, Printer, PrinterState};
use crate::history::{self, Record};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;

const EVENTS: [&str; 4] = ["done", "failed", "stopped", "attention"];
const MAX_TIMEOUT: u64 = 300;
const MAX_COMMAND: usize = 32;
/// Events that may wait for each printer's program.
const QUEUE: usize = 16;
/// How long one read of every printer may take before it is given up.
const STATUS_LIMIT: Duration = Duration::from_secs(15);
const FILE: &str = "notify.json";

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub command: Vec<String>,
    #[serde(default = "every_event")]
    pub events: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}
fn every_event() -> Vec<String> {
    EVENTS.map(String::from).to_vec()
}
fn default_timeout() -> u64 {
    10
}

/// Names the setting that is wrong before typed parsing, without repeating its value: a
/// command can hold private arguments.
pub(crate) fn diagnose(config: &toml::Table) -> Result<(), String> {
    let Some(value) = config.get("notify") else {
        return Ok(());
    };
    let Some(table) = value.as_table() else {
        return Err("notify must be one table. Use [notify].".into());
    };
    let strings = |value: &toml::Value| {
        value
            .as_array()
            .is_some_and(|items| items.iter().all(toml::Value::is_str))
    };
    for (field, value) in table {
        let (right, fix) = match field.as_str() {
            "command" => (
                strings(value),
                "notify.command has the wrong type. Use a list of strings: the program, then its arguments.",
            ),
            "events" => (
                strings(value),
                "notify.events has the wrong type. Use a list with done, failed, stopped or attention.",
            ),
            "timeout_seconds" => (
                value.as_integer().is_some_and(|seconds| seconds >= 0),
                "Set notify.timeout_seconds between 1 and 300.",
            ),
            _ => (
                false,
                "[notify] has an unknown setting. Use only command, events and timeout_seconds.",
            ),
        };
        if !right {
            return Err(fix.into());
        }
    }
    if !table.contains_key("command") {
        return Err("[notify] has no command. Set notify.command to the program to run.".into());
    }
    Ok(())
}

impl Config {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let Some(program) = self.command.first() else {
            return Err("notify.command is empty. Set it to the program to run.".into());
        };
        // Not is_absolute: Windows would then refuse a path without a drive letter.
        if !Path::new(program).has_root() {
            return Err("Set the program in notify.command to its full path.".into());
        }
        // Windows runs these through its command shell.
        if cfg!(windows)
            && Path::new(program).extension().is_some_and(|kind| {
                kind.eq_ignore_ascii_case("bat") || kind.eq_ignore_ascii_case("cmd")
            })
        {
            return Err(
                "Batch files in notify.command are not supported yet. Use an executable program."
                    .into(),
            );
        }
        if self.command.len() > MAX_COMMAND {
            return Err("Use at most 32 items in notify.command.".into());
        }
        if self.command.iter().any(|item| item.contains('\0')) {
            return Err("Remove the NUL character from notify.command.".into());
        }
        if self.events.is_empty() {
            return Err(
                "notify.events is empty. List done, failed, stopped or attention, or remove [notify]."
                    .into(),
            );
        }
        if self
            .events
            .iter()
            .any(|event| !EVENTS.contains(&event.as_str()))
        {
            return Err(
                "notify.events lists an unsupported event. Use only done, failed, stopped and attention."
                    .into(),
            );
        }
        if self.events.iter().collect::<HashSet<_>>().len() != self.events.len() {
            return Err("notify.events lists an event twice. List each event once.".into());
        }
        if self.timeout_seconds == 0 || self.timeout_seconds > MAX_TIMEOUT {
            return Err("Set notify.timeout_seconds between 1 and 300.".into());
        }
        Ok(())
    }
}

/// What the service needs to announce events: the `[notify]` table and the printers' names.
#[derive(Clone)]
pub struct Settings {
    config: Config,
    messages: Vec<crate::messages::Settings>,
    printers: HashMap<String, String>,
}
impl Settings {
    /// None unless `[notify]` is configured.
    pub fn from_config(config: &crate::config::Config) -> Option<Self> {
        Some(Self {
            config: config.notify.clone().or_else(|| {
                (!config.messages.is_empty()).then(|| Config {
                    command: Vec::new(),
                    events: Vec::new(),
                    timeout_seconds: 10,
                })
            })?,
            messages: crate::messages::Settings::from_config(config),
            printers: config
                .printers
                .iter()
                .map(|printer| (printer.id.clone(), printer.name.clone()))
                .collect(),
        })
    }
}

/// Forgets the saved position while notifications are off, so turning them on again later
/// does not announce everything that ended in between.
pub fn forget(root: &Path) {
    let _ = std::fs::remove_file(root.join(FILE));
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Event {
    event: String,
    printer_id: String,
    printer_name: String,
    job_name: Option<String>,
    outcome: String,
    time: String,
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
    /// Whether each printer last needed attention.
    #[serde(default)]
    attention: BTreeMap<String, bool>,
    /// Events whose program has not been started.
    #[serde(default)]
    waiting: Vec<Event>,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    running: bool,
    dropped: bool,
}

struct Progress {
    seen: Seen,
    attention: BTreeMap<String, bool>,
    queues: BTreeMap<String, Queue>,
}

pub(crate) struct Notifier {
    settings: Settings,
    root: PathBuf,
    progress: std::sync::Mutex<Progress>,
    /// Keeps saves in order. Only this module's tasks wait for it.
    saving: tokio::sync::Mutex<()>,
    save_failed: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    logged: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
fn start(
    settings: Settings,
    root: PathBuf,
    backend: &Arc<dyn Backend>,
    interval: Duration,
) -> Arc<Notifier> {
    start_observed(settings, root, backend, interval, Arc::default())
}

/// Starts announcing beside the service. The tasks end when the backend is dropped.
pub(crate) fn start_observed(
    settings: Settings,
    root: PathBuf,
    backend: &Arc<dyn Backend>,
    interval: Duration,
    telemetry: Arc<crate::mqtt_status::Readings>,
) -> Arc<Notifier> {
    for entry in settings.messages.clone() {
        crate::messages::start(entry, root.clone(), backend, interval);
    }
    if settings.config.command.is_empty() {
        return Arc::new(Notifier::new(settings, root));
    }
    // Taken before anything else can add a record: the first start announces only later ones.
    let notifier = Arc::new(Notifier::new(settings, root));
    let (task, backend) = (notifier.clone(), Arc::downgrade(backend));
    tokio::spawn(async move {
        task.restore().await;
        // A slow printer must not hold back jobs that ended on the others.
        tokio::join!(
            task.watch_history(&backend, interval),
            task.watch_attention(&backend, interval, &telemetry)
        );
    });
    notifier
}

impl Notifier {
    fn new(settings: Settings, root: PathBuf) -> Self {
        Self {
            settings,
            root,
            progress: std::sync::Mutex::new(Progress {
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
        eprintln!("{message}");
        #[cfg(test)]
        self.logged.lock().unwrap().push(message.into());
    }

    fn wants(&self, event: &str) -> bool {
        self.settings.config.events.iter().any(|e| e == event)
    }

    async fn restore(self: &Arc<Self>) {
        let saved = match crate::safety::read_state(&self.root.join(FILE)).await {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)
                .ok()
                .filter(|saved| history::parse_time(&saved.seen.at).is_ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.save().await;
                return;
            }
            Err(_) => None,
        };
        let Some(saved) = saved else {
            self.log("Cannot read notify.json, so prints that ended before now are not announced. Check the private data folder; printing is not affected.");
            self.save().await;
            return;
        };
        {
            let mut progress = self.progress();
            progress.seen = saved.seen;
            if self.wants("attention") {
                progress.attention = saved.attention;
                progress
                    .attention
                    .retain(|id, _| self.settings.printers.contains_key(id));
            }
        }
        for event in saved.waiting {
            self.push(event);
        }
        self.run_waiting();
    }

    /// Queues an event, dropping the oldest when the printer's queue is full.
    fn push(&self, event: Event) {
        // Only configured printers have a queue, which bounds how many there are.
        if !self.wants(&event.event) || !self.settings.printers.contains_key(&event.printer_id) {
            return;
        }
        let first_drop = {
            let mut progress = self.progress();
            let queue = progress.queues.entry(event.printer_id.clone()).or_default();
            let full = queue.events.len() >= QUEUE;
            if full {
                queue.events.pop_front();
            }
            queue.events.push_back(event);
            full && !std::mem::replace(&mut queue.dropped, true)
        };
        if first_drop {
            self.log("Too many notifications are waiting, so the oldest are dropped. Check that the program in notify.command finishes quickly.");
        }
    }

    /// Starts one worker for each printer that has events and no worker yet.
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
            tokio::spawn(async move { notifier.work(&id).await });
        }
    }

    async fn work(&self, printer: &str) {
        while let Some(event) = self.next(printer) {
            // Saved as announced before it is started, so a restart never repeats it.
            self.save().await;
            if let Err(message) = self.run(&event).await {
                self.log(&message);
            }
        }
    }

    fn next(&self, printer: &str) -> Option<Event> {
        let mut progress = self.progress();
        let queue = progress.queues.get_mut(printer)?;
        let event = queue.events.pop_front();
        if event.is_none() {
            queue.running = false;
            queue.dropped = false;
        }
        event
    }

    async fn save(&self) {
        use std::sync::atomic::Ordering;
        let _saving = self.saving.lock().await;
        let bytes = {
            let progress = self.progress();
            serde_json::to_vec(&Saved {
                seen: progress.seen.clone(),
                attention: progress.attention.clone(),
                waiting: progress
                    .queues
                    .values()
                    .flat_map(|queue| queue.events.iter().cloned())
                    .collect(),
            })
        };
        let saved = match bytes {
            Ok(bytes) => crate::safety::write_state(&self.root.join(FILE), &bytes)
                .await
                .is_ok(),
            Err(_) => false,
        };
        if !self.save_failed.swap(!saved, Ordering::Relaxed) && !saved {
            self.log("Cannot save notify.json, so a restart may repeat a notification. Check the private data folder; printing is not affected.");
        }
    }

    async fn run(&self, event: &Event) -> Result<(), String> {
        let Some((program, arguments)) = self.settings.config.command.split_first() else {
            return Ok(());
        };
        let mut input = serde_json::to_vec(event)
            .map_err(|_| "Cannot write a notification. Printing is not affected.")?;
        input.push(b'\n');
        let mut command = tokio::process::Command::new(program);
        command
            .args(arguments)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The service's own settings include its password.
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("DUTCHMAN_PRINT_")
            {
                command.env_remove(name);
            }
        }
        #[cfg(unix)]
        command.process_group(0);
        // Starting a program from a slow disk must not hold up the service or its shutdown.
        let runtime = tokio::runtime::Handle::current();
        let mut child = detached(move || {
            let _runtime = runtime.enter();
            command.spawn()
        })
            .await
            .map_err(|_| "Cannot run the notification program. Printing is not affected.")?
            .map_err(|e| {
                format!(
                    "Cannot run the notification program: {}. Set notify.command to an executable file; printing is not affected.",
                    e.kind()
                )
            })?;
        // Declared after the child, so it is dropped while the child still holds its ID.
        #[cfg(unix)]
        let mut group = crate::slicer::SlicerGroup::new(&child);
        let stdin = child.stdin.take();
        let work = async {
            if let Some(mut stdin) = stdin {
                // A program may ignore its input.
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
            }
            child.wait().await
        };
        let limit = self.settings.config.timeout_seconds;
        let result = match tokio::time::timeout(Duration::from_secs(limit), work).await {
            Ok(result) => result,
            Err(_) => {
                #[cfg(unix)]
                group.kill();
                // A process stuck on a dead disk cannot be waited for forever.
                let _ = tokio::time::timeout(Duration::from_secs(5), child.kill()).await;
                return Err(format!(
                    "The notification program did not finish within notify.timeout_seconds ({limit}), so it was ended. Check that program; printing is not affected."
                ));
            }
        };
        #[cfg(unix)]
        group.release();
        match result {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!(
                "The notification program failed ({status}). Check that program; printing is not affected."
            )),
            Err(_) => Err(
                "Cannot tell whether the notification program finished. Printing is not affected."
                    .into(),
            ),
        }
    }

    async fn watch_history(self: &Arc<Self>, backend: &Weak<dyn Backend>, interval: Duration) {
        let path = self.root.join("history.jsonl");
        let mut last = None;
        let mut failed = false;
        while backend.strong_count() > 0 {
            let stamp = tokio::fs::metadata(&path)
                .await
                .ok()
                .map(|file| (file.len(), file.modified().ok()));
            // Read the journal only when it changed.
            if stamp.is_some() && stamp != last {
                match history::journal(&self.root).await {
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
        let seen = self.progress().seen.clone();
        let new = after(records, &seen);
        let Some(last) = new.last() else {
            return false;
        };
        for record in &new {
            let Some((event, outcome)) = classify(record) else {
                continue;
            };
            let Some(name) = self.settings.printers.get(&record.printer) else {
                continue;
            };
            self.push(Event {
                event: event.into(),
                printer_id: record.printer.clone(),
                printer_name: name.clone(),
                job_name: record.job_name.as_deref().map(history::label),
                outcome: outcome.into(),
                time: record.ended_at.clone(),
            });
        }
        self.progress().seen = Seen {
            key: key(last),
            at: last.ended_at.clone(),
        };
        true
    }

    async fn watch_attention(
        self: &Arc<Self>,
        backend: &Weak<dyn Backend>,
        interval: Duration,
        telemetry: &crate::mqtt_status::Readings,
    ) {
        if !self.wants("attention") {
            return;
        }
        // The backend is read directly: the shared bed check must not see these reads.
        while let Some(printers) = backend.upgrade() {
            let reports = tokio::time::timeout(STATUS_LIMIT, printers.printers()).await;
            drop(printers);
            if let Ok(Ok(reports)) = reports {
                for report in &reports {
                    telemetry.observe_raw(report);
                }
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
                });
            }
        }
        changed
    }
}

/// Runs on a thread of its own. At shutdown the runtime waits for its blocking pool without a
/// limit, so work that may hang on a dead disk must not go there.
async fn detached<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<T> {
    let (send, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("notify-start".into())
        .spawn(move || {
            let _ = send.send(work());
        })?;
    result
        .await
        .map_err(|_| std::io::Error::other("the start did not finish"))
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
#[path = "notify_tests.rs"]
mod tests;
