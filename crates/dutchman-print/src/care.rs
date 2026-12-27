//! Advisory printer care. Its files and locks are never prerequisites for machine actions.
use crate::{backend::Error, history::Record};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::Path,
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tokio::io::AsyncReadExt as _;

pub(crate) const MAX_BYTES: u64 = 8 << 20;
const MAX_TASKS: usize = 1000;
const MAX_LOG: usize = 10_000;
// One more than the retained journal: the old head and the new tail coexist at rotation.
const MAX_SEEN: usize = 10_001;
const STORAGE: &str = "Cannot save printer care. Check permissions and free space in the private data folder; printer actions are unaffected.";
const DAMAGED: &str = "Printer care data was damaged or too large and was put aside. Review care.damaged files in the private data folder and recreate your tasks. Older care totals are unavailable; printer actions are unaffected.";
fn storage(_: impl std::fmt::Display) -> Error {
    Error::Failed(STORAGE.into())
}
fn refuse(message: &str) -> Error {
    Error::Refused(message.into())
}
fn plain(s: &str, max: usize, empty: bool) -> bool {
    s.len() <= max && (empty || !s.trim().is_empty()) && !s.chars().any(char::is_control)
}
fn valid_printer(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn timestamp(s: &str) -> Result<OffsetDateTime, Error> {
    OffsetDateTime::parse(s, &Rfc3339).map_err(storage)
}
fn stamp(t: OffsetDateTime) -> Result<String, Error> {
    t.format(&Rfc3339).map_err(storage)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Usage {
    pub seconds: u64,
    pub unknown_seconds: u64,
    #[serde(default)]
    pub unknown_duration_jobs: u64,
    pub grams: f64,
    pub unknown_grams_jobs: u64,
}
impl Usage {
    fn since(&self, baseline: &Self) -> Self {
        Self {
            seconds: self.seconds.saturating_sub(baseline.seconds),
            unknown_seconds: self
                .unknown_seconds
                .saturating_sub(baseline.unknown_seconds),
            unknown_duration_jobs: self
                .unknown_duration_jobs
                .saturating_sub(baseline.unknown_duration_jobs),
            grams: ((self.grams - baseline.grams).max(0.0) * 1_000_000.0).round() / 1_000_000.0,
            unknown_grams_jobs: self
                .unknown_grams_jobs
                .saturating_sub(baseline.unknown_grams_jobs),
        }
    }
    fn valid(&self) -> bool {
        self.grams.is_finite() && (0.0..=1_000_000_000_000_000.0).contains(&self.grams)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Task {
    pub id: String,
    pub printer: String,
    pub name: String,
    pub hours: Option<f64>,
    pub days: Option<u32>,
    pub grams: Option<f64>,
    pub last_done: String,
    pub note: String,
    baseline: Usage,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Completion {
    pub task: String,
    pub printer: String,
    pub name: String,
    pub done_at: String,
    pub note: String,
}
#[derive(Default, Deserialize, Serialize)]
struct State {
    tasks: Vec<Task>,
    totals: BTreeMap<String, Usage>,
    seen: VecDeque<String>,
    log: VecDeque<Completion>,
    #[serde(default)]
    warning: Option<String>,
}
#[derive(Clone, Deserialize, Serialize, clap::Args)]
pub struct Add {
    #[arg(long)]
    pub printer: String,
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub hours: Option<f64>,
    #[arg(long)]
    pub days: Option<u32>,
    #[arg(long)]
    pub grams: Option<f64>,
    #[arg(long, default_value = "")]
    #[serde(default)]
    pub note: String,
}
impl Add {
    fn validate(&self) -> Result<(), Error> {
        if !valid_printer(&self.printer)
            || !plain(&self.name, 256, false)
            || !plain(&self.note, 1024, true)
        {
            return Err(refuse("Use a printer ID, a care name of 1 to 256 bytes, and a note of at most 1024 bytes, without control characters."));
        }
        if self.hours.is_none() && self.days.is_none() && self.grams.is_none()
            || self
                .hours
                .is_some_and(|n| !n.is_finite() || n <= 0.0 || n > 1_000_000.0)
            || self
                .grams
                .is_some_and(|n| !n.is_finite() || n <= 0.0 || n > 1_000_000_000.0)
            || self.days.is_some_and(|n| n == 0 || n > 365_000)
        {
            return Err(refuse("Choose at least one positive care interval: hours up to 1000000, days up to 365000, or grams up to 1000000000."));
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub task: Task,
    pub usage: Usage,
    pub due: bool,
    pub detail: String,
}
#[derive(Serialize, Deserialize)]
pub struct List {
    pub tasks: Vec<Entry>,
    pub warning: Option<String>,
}

// Separate cross-process locking, following the history journal's portable lock protocol.
async fn lock(root: &Path) -> Result<std::fs::File, Error> {
    for _ in 0..100 {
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
        match options.open(root.join("care.lock")) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    match rustix::fs::flock(
                        &file,
                        rustix::fs::FlockOperation::NonBlockingLockExclusive,
                    ) {
                        Ok(()) => return Ok(file),
                        Err(e) if e == rustix::io::Errno::WOULDBLOCK => {}
                        Err(e) => return Err(storage(e)),
                    }
                }
                #[cfg(windows)]
                return Ok(file);
                #[cfg(not(any(unix, windows)))]
                return Err(storage("Unsupported locking"));
            }
            #[cfg(windows)]
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(e.raw_os_error(), Some(32 | 33)) => {}
            Err(e) => return Err(storage(e)),
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(storage("Care is busy"))
}
fn validate(state: &State) -> Result<(), Error> {
    if state.tasks.len() > MAX_TASKS
        || state.log.len() > MAX_LOG
        || state.seen.len() > MAX_SEEN
        || state.totals.len() > 256
        || state
            .totals
            .iter()
            .any(|(p, u)| !valid_printer(p) || !u.valid())
        || state
            .seen
            .iter()
            .any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        || state.warning.as_ref().is_some_and(|s| s != DAMAGED)
    {
        return Err(storage("Invalid state"));
    }
    let mut ids = HashSet::new();
    for t in &state.tasks {
        Add {
            printer: t.printer.clone(),
            name: t.name.clone(),
            hours: t.hours,
            days: t.days,
            grams: t.grams,
            note: t.note.clone(),
        }
        .validate()?;
        crate::validate_job_id(&t.id).map_err(storage)?;
        if !ids.insert(&t.id) || !t.baseline.valid() {
            return Err(storage("Invalid task"));
        }
        timestamp(&t.last_done)?;
    }
    for l in &state.log {
        crate::validate_job_id(&l.task).map_err(storage)?;
        if !valid_printer(&l.printer) || !plain(&l.name, 256, false) || !plain(&l.note, 1024, true)
        {
            return Err(storage("Invalid log"));
        }
        timestamp(&l.done_at)?;
    }
    Ok(())
}
/// Validate a bounded saved file without acquiring locks or recovering damaged data.
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_BYTES
        && serde_json::from_slice::<State>(bytes).is_ok_and(|state| validate(&state).is_ok())
}

async fn load(root: &Path) -> Result<State, Error> {
    tokio::time::timeout(std::time::Duration::from_secs(2), load_file(root))
        .await
        .map_err(storage)?
}
async fn load_file(root: &Path) -> Result<State, Error> {
    let path = root.join("care.json");
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(storage("Care must be a regular file"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(storage(e)),
        Ok(_) => {}
    }
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(storage(e)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(storage)?;
    let parsed = if bytes.len() as u64 <= MAX_BYTES {
        serde_json::from_slice::<State>(&bytes)
            .ok()
            .filter(|s| validate(s).is_ok())
    } else {
        None
    };
    if let Some(s) = parsed {
        return Ok(s);
    }
    let id = crate::new_job_id().map_err(storage)?;
    tokio::fs::rename(path, root.join(format!("care.damaged-{id}.json")))
        .await
        .map_err(storage)?;
    crate::log_file::say(DAMAGED);
    let state = State {
        warning: Some(DAMAGED.into()),
        ..State::default()
    };
    save(root, &state).await?;
    Ok(state)
}
async fn save(root: &Path, state: &State) -> Result<(), Error> {
    validate(state)?;
    let bytes = serde_json::to_vec(state).map_err(storage)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(storage("Care is full"));
    }
    crate::safety::write_state(&root.join("care.json"), &bytes)
        .await
        .map_err(storage)
}
fn key(r: &Record) -> String {
    // Same execution identity as history; bed-clear events do not affect care.
    let mut bytes = Vec::new();
    let execution_time = if r.job_id.is_some() {
        r.started_at.as_deref().unwrap_or("")
    } else {
        r.started_at.as_deref().unwrap_or(&r.ended_at)
    };
    for part in [
        &r.printer,
        r.job_id.as_deref().unwrap_or(""),
        execution_time,
    ] {
        bytes.extend_from_slice(&(part.len() as u64).to_le_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    crate::safety::hash(&bytes)
}
fn count(state: &mut State, records: &[Record]) -> Result<bool, Error> {
    let mut seen: HashSet<String> = state.seen.iter().cloned().collect();
    let mut changed = false;
    for r in records {
        if r.outcome == "bed_clear"
            || (r.outcome == "cancelled" && r.started_at.is_none() && r.duration_seconds.is_none())
        {
            continue;
        }
        let k = key(r);
        if !seen.insert(k.clone()) {
            continue;
        }
        if !valid_printer(&r.printer)
            || (!state.totals.contains_key(&r.printer) && state.totals.len() >= 256)
        {
            return Err(storage("Printer limit"));
        }
        let u = state.totals.entry(r.printer.clone()).or_default();
        let seconds = r.duration_seconds.filter(|n| *n <= 366 * 86400);
        let estimate_seconds = r
            .estimate
            .as_ref()
            .and_then(|e| e.seconds)
            .filter(|n| *n <= 366 * 86400);
        if seconds.is_none() && estimate_seconds.is_none() {
            u.unknown_duration_jobs = u.unknown_duration_jobs.saturating_add(1);
        }
        if matches!(
            r.outcome.as_str(),
            "done" | "stopped" | "cancelled" | "failed"
        ) {
            u.seconds = u.seconds.saturating_add(seconds.unwrap_or(0));
            if seconds.is_none() {
                u.unknown_seconds = u
                    .unknown_seconds
                    .saturating_add(estimate_seconds.unwrap_or(0));
            }
        } else {
            u.unknown_seconds = u
                .unknown_seconds
                .saturating_add(seconds.or(estimate_seconds).unwrap_or(0));
        }
        if let Some(g) = r
            .estimate
            .as_ref()
            .and_then(|e| e.filament_g)
            .filter(|g| r.outcome == "done" && *g > 0.0 && *g <= 1_000_000.0)
        {
            u.grams = ((u.grams + g) * 1_000_000.0).round() / 1_000_000.0;
        } else {
            u.unknown_grams_jobs = u.unknown_grams_jobs.saturating_add(1);
        }
        state.seen.push_back(k);
        if state.seen.len() > MAX_SEEN {
            state.seen.pop_front();
        }
        changed = true;
    }
    Ok(changed)
}
/// Called with the history lock held, after each durable append, before another rotation.
/// A crash before this checkpoint is recovered by reading the retained journal.
pub(crate) async fn observe(root: &Path, records: &[Record], tail: &Record) {
    let result = async {
        let _lock = lock(root).await?;
        let mut state = load(root).await?;
        let changed = count(&mut state, records)?;
        let tail_changed = count(&mut state, std::slice::from_ref(tail))?;
        if changed || tail_changed {
            save(root, &state).await?;
        }
        Ok::<_, Error>(())
    }
    .await;
    if result.is_err() {
        crate::log_file::say(STORAGE);
    }
}
// All catch-up operations take history then care, the same order as append. Reading care
// reports alone takes only the care lock and never holds any machine-action lock.
async fn current(root: &Path) -> Result<(std::fs::File, std::fs::File, State), Error> {
    let history = crate::history::lock(root).await?;
    let care = lock(root).await?;
    let mut state = load(root).await?;
    let records = crate::history::journal(root).await?;
    if count(&mut state, &records)? {
        save(root, &state).await?;
    }
    Ok((history, care, state))
}
fn entries(state: &State, now: OffsetDateTime, due_only: bool) -> Result<List, Error> {
    let mut tasks = Vec::new();
    for t in &state.tasks {
        let usage = state
            .totals
            .get(&t.printer)
            .cloned()
            .unwrap_or_default()
            .since(&t.baseline);
        let elapsed = (now - timestamp(&t.last_done)?).whole_seconds().max(0) as f64;
        let due = t.hours.is_some_and(|h| usage.seconds as f64 >= h * 3600.0)
            || t.days.is_some_and(|d| elapsed >= f64::from(d) * 86400.0)
            || t.grams.is_some_and(|g| usage.grams >= g);
        if !due_only || due {
            let detail = format!("{:.2} print hours, {:.1} estimated grams; plus up to {:.2} h that Print lost track of; {} jobs with unknown filament use; {} jobs with no usable duration estimate.", usage.seconds as f64 / 3600.0, usage.grams, usage.unknown_seconds as f64 / 3600.0, usage.unknown_grams_jobs, usage.unknown_duration_jobs);
            tasks.push(Entry {
                task: t.clone(),
                usage,
                due,
                detail,
            });
        }
    }
    Ok(List {
        tasks,
        warning: state.warning.clone(),
    })
}
pub async fn list(root: &Path, due_only: bool) -> Result<List, Error> {
    let (_history, _care, state) = current(root).await?;
    entries(&state, OffsetDateTime::now_utc(), due_only)
}
pub async fn add(root: &Path, request: Add) -> Result<Task, Error> {
    request.validate()?;
    let (_history, _care, mut state) = current(root).await?;
    if state.tasks.len() >= MAX_TASKS {
        return Err(refuse(
            "Printer care is full. Remove an old task before adding one.",
        ));
    }
    let task = Task {
        id: crate::new_job_id().map_err(storage)?,
        baseline: state
            .totals
            .get(&request.printer)
            .cloned()
            .unwrap_or_default(),
        printer: request.printer,
        name: request.name,
        hours: request.hours,
        days: request.days,
        grams: request.grams,
        last_done: stamp(OffsetDateTime::now_utc())?,
        note: request.note,
    };
    state.tasks.push(task.clone());
    save(root, &state).await?;
    Ok(task)
}
pub async fn done(root: &Path, id: &str, note: Option<String>) -> Result<Task, Error> {
    if note.as_ref().is_some_and(|s| !plain(s, 1024, true)) {
        return Err(refuse(
            "Use a care note of at most 1024 bytes without control characters.",
        ));
    }
    let (_history, _care, mut state) = current(root).await?;
    let t = state
        .tasks
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or(Error::NotFound)?;
    t.baseline = state.totals.get(&t.printer).cloned().unwrap_or_default();
    // A backward wall clock never moves the last completion backward.
    t.last_done = stamp(OffsetDateTime::now_utc().max(timestamp(&t.last_done)?))?;
    if let Some(n) = note {
        t.note = n;
    }
    let task = t.clone();
    state.log.push_back(Completion {
        task: t.id.clone(),
        printer: t.printer.clone(),
        name: t.name.clone(),
        done_at: t.last_done.clone(),
        note: t.note.clone(),
    });
    if state.log.len() > MAX_LOG {
        state.log.pop_front();
    }
    save(root, &state).await?;
    Ok(task)
}
pub async fn remove(root: &Path, id: &str) -> Result<(), Error> {
    let (_history, _care, mut state) = current(root).await?;
    let before = state.tasks.len();
    state.tasks.retain(|t| t.id != id);
    if before == state.tasks.len() {
        return Err(Error::NotFound);
    }
    save(root, &state).await
}
pub async fn log(root: &Path, printer: &str) -> Result<Vec<Completion>, Error> {
    let (_history, _care, state) = current(root).await?;
    Ok(state
        .log
        .into_iter()
        .rev()
        .filter(|l| l.printer == printer)
        .collect())
}
pub fn suggest(printer: &str) -> Result<serde_json::Value, Error> {
    if !valid_printer(printer) {
        return Err(refuse("Choose a configured printer ID."));
    }
    Ok(
        serde_json::json!({"note":"General habits, not any maker's instructions. Follow your printer's manual for safe cleaning, inspection and lubrication; adjust intervals to its materials and use.","commands":[
        format!("dutchman-print care add --printer {printer} --name \"Inspect and clean the nozzle\" --hours 200"),
        format!("dutchman-print care add --printer {printer} --name \"Inspect belts\" --days 30"),
        format!("dutchman-print care add --printer {printer} --name \"Inspect rods and guides\" --hours 200 --days 90")]}),
    )
}
pub async fn due_names(root: &Path) -> BTreeMap<String, Vec<String>> {
    if matches!(tokio::fs::metadata(root.join("care.json")).await, Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return BTreeMap::new();
    }
    // Printer lists ask every few seconds, so this never reads or locks history: `observe`
    // counts each finished print, and catches up on any it missed.
    let result = async {
        let _care = lock(root).await?;
        entries(&load(root).await?, OffsetDateTime::now_utc(), true)
    }
    .await;
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    match result {
        Ok(list) => {
            for entry in list.tasks {
                names
                    .entry(entry.task.printer)
                    .or_default()
                    .push(entry.task.name);
            }
        }
        Err(_) => crate::log_file::say(STORAGE),
    }
    names
}
pub async fn review(root: &Path, printer: &str, estimate: &mut crate::backend::Estimate) {
    if let Some(names) = due_names(root).await.get(printer) {
        let note = format!("Printer care due: {}. Review care list for every due task and record completed care with care done.", names.iter().take(8).cloned().collect::<Vec<_>>().join(", "));
        let prior = estimate.note.take().unwrap_or_default();
        estimate.note = Some(if prior.is_empty() {
            note
        } else {
            format!("{prior} {note}")
        });
    }
}
/// Display-only annotation. Machine actions use the unmodified backend job lookup.
pub async fn job_report(root: &Path, mut job: crate::backend::Job) -> crate::backend::Job {
    if job.state == crate::backend::JobState::Ready {
        review(root, &job.printer, &mut job.estimate).await;
    }
    job
}
pub async fn printer_values(
    root: &Path,
    printers: &[crate::backend::Printer],
) -> Result<Vec<serde_json::Value>, Error> {
    let names = due_names(root).await;
    printers
        .iter()
        .map(|p| {
            let mut value = serde_json::to_value(p).map_err(storage)?;
            // Left out when nothing is due, like every other optional field.
            if let (Some(object), Some(due)) = (value.as_object_mut(), names.get(&p.id)) {
                object.insert("care_due".into(), serde_json::json!(due));
            }
            Ok(value)
        })
        .collect()
}
pub async fn printer_text(root: &Path, printers: &[crate::backend::Printer]) -> String {
    printer_text_with(root, printers, false).await
}

pub async fn printer_text_with(
    root: &Path,
    printers: &[crate::backend::Printer],
    slots: bool,
) -> String {
    let names = due_names(root).await;
    let mut text = crate::text_report_with(printers, slots);
    for p in printers {
        if let Some(due) = names.get(&p.id) {
            text.push_str(&format!(
                "{}: Care due: {}\n",
                crate::terminal_line(&p.name),
                crate::terminal_line(&due.join(", "))
            ));
        }
    }
    text
}

#[cfg(test)]
#[path = "care_tests.rs"]
mod tests;
