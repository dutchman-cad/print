//! Durable FIFO proposals and explicitly confirmed dispatch. No background dispatch.
use super::*;
use crate::backend::{JobState, JobSummary, Printer, PrinterState};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[path = "queue_sliced.rs"]
mod sliced;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub(super) struct Entry {
    pub id: String,
    pub job: String,
    pub target: String,
    pub profile: Option<String>,
    pub kind: Option<String>,
    pub reason: Option<String>,
    pub prepared: Option<String>,
    pub attempted: bool,
    /// Set when one request queued several copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopyOf>,
    /// The printer model that an already sliced file names. Set only when the entry was added
    /// for other printers than the job's; without it, the file stays with that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_model: Option<String>,
}
/// Which copy of a part this entry prints. The numbers stay when other copies leave the queue.
#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub(super) struct CopyOf {
    number: usize,
    of: usize,
    /// The same for all copies of one request.
    batch: String,
    /// For example `bracket.3mf, 3 of 20`.
    label: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Add {
    job: String,
    target: String,
    profile: Option<String>,
    kind: Option<String>,
    copies: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Removal {
    copies: Option<String>,
}
#[derive(Serialize)]
pub(super) struct Proposal {
    id: String,
    printer: Option<String>,
    reason: Option<String>,
}
#[derive(Deserialize)]
pub(super) struct View {
    #[serde(default)]
    details: bool,
}
/// What `?details=true` adds, so that a reader needs no request per entry.
#[derive(Default, Serialize)]
pub(super) struct Details {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimate_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bed_check: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maybe_started: Option<bool>,
}
#[derive(Serialize)]
pub(super) struct Detailed<T> {
    #[serde(flatten)]
    row: T,
    #[serde(flatten)]
    details: Details,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Move {
    position: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    printer: String,
}
fn reason(problem: &Problem) -> String {
    problem
        .1
        .message
        .char_indices()
        .take_while(|(offset, ch)| offset + ch.len_utf8() <= 1024)
        .map(|(_, ch)| ch)
        .collect()
}
fn record_start_failure(entry: &mut Entry, error: &crate::backend::Error) {
    // Only an explicit transport guarantee can release the durable reservation.
    if matches!(error, crate::backend::Error::NotSent(_)) {
        entry.attempted = false;
    }
}
fn missing() -> Problem {
    (
        StatusCode::NOT_FOUND,
        "Queue entry not found. List the queue again.".into(),
    )
}
fn refused(message: &str) -> Problem {
    // This queue request stopped before any backend attempt for its entry.
    backend_error(Error::NotSent(message.into()))
}
// An earlier Start of this job may have reached the printer, so never claim `sent: false`:
// clients read that as permission to start again.
fn maybe_started(message: &str) -> Problem {
    (StatusCode::CONFLICT, message.into())
}
pub(super) async fn load(app: &App) -> Result<Vec<Entry>, Problem> {
    match crate::safety::read_state(&app.config.storage.data_dir.join("queue.json")).await {
        Ok(bytes) => parse_queue(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) if crate::safety::is_slow(&e) => Err(slow_read()),
        Err(_) => Err(queue_error()),
    }
}
async fn save(app: &App, entries: &[Entry]) -> Result<(), Problem> {
    let _write = app.actions.lock().await;
    let bytes = serde_json::to_vec(entries).map_err(internal)?;
    if bytes.len() > 16 << 20 {
        return Err(internal("queue state capacity"));
    }
    crate::safety::write_state(&app.config.storage.data_dir.join("queue.json"), &bytes)
        .await
        .map_err(internal)
}
pub(super) async fn list(State(app): State<Shared>) -> Json<Vec<Entry>> {
    Json(app.queue.lock().await.clone())
}
pub(super) async fn list_request(State(app): State<Shared>, Query(view): Query<View>) -> Response {
    let Json(entries) = list(State(app.clone())).await;
    if !view.details {
        return Json(entries).into_response();
    }
    let details = describe(&app, &entries).await;
    Json(detailed(entries, details)).into_response()
}
fn detailed<T>(rows: Vec<T>, details: Vec<Details>) -> Vec<Detailed<T>> {
    rows.into_iter()
        .zip(details)
        .map(|(row, details)| Detailed { row, details })
        .collect()
}
/// Names, estimates and bed checks for these entries, in order. Reads no printer and holds no
/// queue lock. What is missing or slow to read is left out; it never fails the list.
async fn describe(app: &App, entries: &[Entry]) -> Vec<Details> {
    const WAIT: Duration = Duration::from_secs(2);
    let ids: Vec<&str> = entries
        .iter()
        .flat_map(|e| std::iter::once(&e.job).chain(&e.prepared))
        .map(String::as_str)
        .collect();
    let jobs = tokio::time::timeout(WAIT, app.backend.job_summaries(&ids))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let checks = tokio::time::timeout(WAIT, bed_checks(app, entries, &jobs))
        .await
        .unwrap_or_default();
    entries
        .iter()
        .map(|entry| {
            // The job prepared for the reviewed printer knows its own print time.
            let known = [entry.prepared.as_ref(), Some(&entry.job)];
            let known = || known.into_iter().flatten().filter_map(|id| jobs.get(id));
            Details {
                name: entry
                    .copy
                    .as_ref()
                    .map(|copy| copy.label.clone())
                    .or_else(|| known().next().map(|job| job.name.clone())),
                estimate_seconds: known().find_map(|job| job.seconds),
                bed_check: checks.get(&entry.id).cloned(),
                maybe_started: entry.attempted.then_some(true),
            }
        })
        .collect()
}
/// The printer whose bed check would let an entry be proposed, by entry id. As in matching,
/// printers that can take a job go to their earliest entry first. Each printer that needs a
/// check is then named only for the entry that would get it, so its dispatch is accepted.
async fn bed_checks(
    app: &App,
    entries: &[Entry],
    jobs: &HashMap<String, JobSummary>,
) -> HashMap<String, String> {
    let mut checks = HashMap::new();
    let reserved: HashSet<&str> = entries
        .iter()
        .filter(|entry| entry.attempted)
        .filter_map(|entry| Some(jobs.get(entry.prepared.as_ref()?)?.printer.as_str()))
        .collect();
    let (mut waiting, mut ready): (Vec<_>, Vec<_>) = app
        .backend
        .beds()
        .await
        .into_iter()
        .filter(|(id, _)| {
            !reserved.contains(id.as_str()) && app.backend.check_action(id, "start").is_ok()
        })
        .partition(|(_, needs_check)| *needs_check);
    let saved = app.saved.lock().await;
    for entry in entries.iter().filter(|entry| !entry.attempted) {
        if waiting.is_empty() {
            break;
        }
        let Some(source) = jobs.get(&entry.job).filter(|job| job.ready) else {
            continue;
        };
        let Some(saved) = saved.get(&entry.job) else {
            continue;
        };
        let bound = entry.prepared.as_ref();
        let fits = |(printer, _): &(String, bool)| {
            (entry.target == "any" || entry.target == *printer)
                && bound.is_none_or(|id| jobs.get(id).is_some_and(|job| job.printer == *printer))
                && if entry.file_model.is_some() && source.printer != *printer {
                    sliced::fitted(app, entry, saved, &source.printer, printer)
                } else {
                    presets_match(app, entry, saved, &source.printer, printer)
                }
        };
        if let Some(index) = ready.iter().position(fits) {
            ready.remove(index);
            continue;
        }
        let mut first = None;
        waiting.retain(|bed| {
            let taken = fits(bed);
            if taken && first.is_none() {
                first = Some(bed.0.clone());
            }
            !taken
        });
        if let Some(printer) = first {
            checks.insert(entry.id.clone(), printer);
        }
    }
    checks
}
const DISPATCH_TRIED: &str = "Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically.";
const COPIES_TRIED: &str = "Every copy left in the queue may have been started. Read its tracked job, then remove it by its id alone.";
const ALREADY_TRIED: &str = "Someone already tried to start or cancel this job, so it cannot be queued. Check the printer. If you need another part, add the file again.";
pub(super) async fn add(
    State(app): State<Shared>,
    Json(input): Json<Add>,
) -> Result<Response, Problem> {
    crate::validate_job_id(&input.job).map_err(bad)?;
    for text in [&input.job, &input.target]
        .into_iter()
        .chain(input.profile.iter())
        .chain(input.kind.iter())
    {
        if text.is_empty() || text.len() > 256 || text.chars().any(char::is_control) {
            return Err(bad(
                "Use nonempty queue fields of at most 256 plain text bytes.",
            ));
        }
    }
    let mut entries = app.queue.lock().await;
    if entries.len() >= 5000 {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "The queue is full. Remove entries first.".into(),
        ));
    }
    if entries
        .iter()
        .any(|e| e.job == input.job || e.prepared.as_ref() == Some(&input.job))
    {
        return Err(refused("This job is already queued."));
    }
    // Asked before the job is read: the queue lock lets no new direct start in, and one that
    // ends from here on is already recorded when the job is read below.
    if app.is_starting(&input.job) {
        return Err(maybe_started(ALREADY_TRIED));
    }
    let job = app.backend.job(&input.job).await.map_err(backend_error)?;
    if job.state != JobState::Ready || !app.saved.lock().await.contains_key(&input.job) {
        return Err(refused("Queue a prepared, ready service job."));
    }
    let count = crate::plates::api::queue_count(input.copies, job.estimate.parts).map_err(bad)?;
    if !(1..=100).contains(&count) {
        return Err(bad("Choose 1 to 100 copies."));
    }
    if entries.len().saturating_add(count) > 5000 {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "The queue has no room for all of these copies. Remove entries or ask for fewer copies."
                .into(),
        ));
    }

    if job.estimate.parts.is_some() && input.target != job.printer {
        return Err(bad(
            "Queue a placed plate for its original printer. Prepare it again for another bed.",
        ));
    }
    // After a start with a lost reply the job can still be ready, and it may be printing.
    let id = input.job.as_str();
    let waiting = app.backend.waiting_jobs(&[id]).await;
    if !waiting.map_err(backend_error)?.contains_key(id) {
        return Err(maybe_started(ALREADY_TRIED));
    }
    if job.estimate.sliced && input.profile.is_some() {
        return Err(refused(
            "This file is already sliced, so a slicer profile does not apply to it. Leave out the profile.",
        ));
    }
    if input.target != "any" {
        app.backend
            .check_action(&input.target, "start")
            .map_err(backend_error)?;
        if app.backend.queue_profile(&input.target).is_none() {
            return Err(bad("Choose a configured printer or any."));
        }
    }
    // Read last, because this reads the whole file.
    let file_model = if job.estimate.sliced && input.target != job.printer {
        Some(sliced::model(&app, &input.job).await?)
    } else {
        None
    };
    let batch = crate::new_job_id().map_err(internal)?;
    let mut added = Vec::new();
    for number in 1..=count {
        added.push(Entry {
            id: crate::new_job_id().map_err(internal)?,
            job: if number == 1 {
                input.job.clone()
            } else {
                crate::new_job_id().map_err(internal)?
            },
            target: input.target.clone(),
            profile: input.profile.clone(),
            kind: input.kind.clone(),
            reason: None,
            prepared: None,
            attempted: false,
            copy: (count > 1).then(|| CopyOf {
                number,
                of: count,
                batch: batch.clone(),
                label: crate::plates::api::queue_label(
                    &job.name,
                    number,
                    count,
                    job.estimate.parts,
                ),
            }),
            file_model: file_model.clone(),
        });
    }
    // The first copy prints the uploaded job. Every other copy gets a job of its own.
    let copies: Vec<String> = added.iter().skip(1).map(|e| e.job.clone()).collect();
    if !copies.is_empty() {
        copy_jobs(&app, &input.job, &copies).await?;
    }
    // Replacing queue.json adds every copy at once. Until then a restart finds none of them,
    // and their jobs expire like any other job that was never queued.
    let mut next = entries.clone();
    next.extend(added.iter().cloned());
    if let Err(error) = save(&app, &next).await {
        // A failed save can still have replaced the file. Drop the copies' jobs only once the
        // file is known to list none of them; otherwise leave them to expire.
        if !copies.is_empty() && save(&app, &entries).await.is_ok() {
            discard(&app, &copies).await;
        }
        return Err(error);
    }
    *entries = next;
    if input.copies.is_some() {
        return Ok((StatusCode::CREATED, Json(added)).into_response());
    }
    let entry = added.pop().ok_or_else(missing)?;
    Ok((StatusCode::CREATED, Json(entry)).into_response())
}
/// Track one ready job per id, sharing the source job's files, or change nothing. The caller
/// holds the queue lock, which keeps those files from expiring meanwhile.
async fn copy_jobs(app: &App, job: &str, ids: &[String]) -> Result<(), Problem> {
    let storage = app.config.storage.clone();
    tokio::task::spawn_blocking(move || {
        hardening::check_storage(&storage.data_dir, storage.max_data, storage.min_free)
    })
    .await
    .map_err(internal)?
    .map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server has too little storage for these copies. Free space, then add them again."
                .into(),
        )
    })?;
    if app
        .backend
        .review_digest(Some(job))
        .await
        .map_err(backend_error)?
        .is_none()
    {
        return Err(refused("Prepare and review the original job again."));
    }
    {
        let mut saved = app.saved.lock().await;
        if saved.len().saturating_add(ids.len()) > 5000 {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many saved jobs. Remove entries and wait for jobs to expire.".into(),
            ));
        }
        let source = saved.get(job).ok_or_else(missing)?;
        let (options, preview) = (source.options.clone(), source.preview.clone());
        let files = source.folder(job).to_owned();
        for id in ids {
            saved.insert(
                id.clone(),
                Saved {
                    options: options.clone(),
                    created: app.config.clock.now(),
                    preview: preview.clone(),
                    files: Some(files.clone()),
                },
            );
        }
    }
    let kept: Result<(), Problem> = async {
        // First the list that expiry works from, so that no crash can leave a job behind that
        // nothing removes.
        {
            let _write = app.actions.lock().await;
            write_saved(app).await?;
        }
        app.backend
            .copy_job(job, ids)
            .await
            .map_err(backend_error)?;
        checkpoint(app).await
    }
    .await;
    if kept.is_err() {
        discard(app, ids).await;
    }
    kept
}
/// Forget copies that never reached the queue. Their files belong to the source job.
async fn discard(app: &App, ids: &[String]) {
    let _ = app.backend.drop_copies(ids).await;
    app.saved.lock().await.retain(|id, _| !ids.contains(id));
    // A failed save is tried again on the next expiry tick.
    let _ = checkpoint(app).await;
}
pub(super) async fn remove_request(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Query(input): Query<Removal>,
) -> Result<Response, Problem> {
    match input.copies.as_deref() {
        None => Ok(remove(State(app), Path(id)).await?.into_response()),
        Some("unstarted") => Ok(Json(remove_unstarted(&app, &id).await?).into_response()),
        Some(_) => Err(bad(
            "Use copies=unstarted to remove the copies that were not started.",
        )),
    }
}
/// Remove every copy queued with this entry, except those whose Start may have been sent.
async fn remove_unstarted(app: &App, id: &str) -> Result<Vec<Entry>, Problem> {
    let mut entries = app.queue.lock().await;
    let entry = entries.iter().find(|e| e.id == id).ok_or_else(missing)?;
    let batch = entry
        .copy
        .as_ref()
        .map(|c| c.batch.clone())
        .ok_or_else(|| {
            bad("This entry is not one of several copies. Remove it by its id alone.")
        })?;
    let (removed, kept): (Vec<Entry>, Vec<Entry>) = entries
        .iter()
        .cloned()
        .partition(|e| !e.attempted && e.copy.as_ref().is_some_and(|copy| copy.batch == batch));
    if removed.is_empty() {
        return Err(maybe_started(COPIES_TRIED));
    }
    save(app, &kept).await?;
    *entries = kept;
    Ok(removed)
}
pub(super) async fn remove(
    State(app): State<Shared>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let mut entries = app.queue.lock().await;
    let index = entries
        .iter()
        .position(|e| e.id == id)
        .ok_or_else(missing)?;
    let removed = entries.remove(index);
    if let Err(error) = save(&app, &entries).await {
        entries.insert(index, removed);
        return Err(error);
    }
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn move_entry(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Json(input): Json<Move>,
) -> Result<Json<Vec<Entry>>, Problem> {
    let mut entries = app.queue.lock().await;
    let index = entries
        .iter()
        .position(|e| e.id == id)
        .ok_or_else(missing)?;
    if input.position >= entries.len() {
        return Err(bad("Use a zero-based position inside the queue."));
    }
    let previous = entries.clone();
    let entry = entries.remove(index);
    entries.insert(input.position, entry);
    if let Err(error) = save(&app, &entries).await {
        *entries = previous;
        return Err(error);
    }
    Ok(Json(entries.clone()))
}
async fn matches(app: &App, entry: &Entry, printer: &Printer) -> bool {
    printer.needs_clearing == Some(false) && compatible(app, entry, printer).await
}
// All matching checks except bed clearance, also used to explain a waiting proposal.
async fn compatible(app: &App, entry: &Entry, printer: &Printer) -> bool {
    if printer.state != PrinterState::Idle || !printer.controls.iter().any(|c| c == "start") {
        return false;
    }
    compatible_for_plan(app, entry, printer).await
}
pub(super) async fn compatible_for_plan(app: &App, entry: &Entry, printer: &Printer) -> bool {
    if entry.attempted || (entry.target != "any" && entry.target != printer.id) {
        return false;
    }
    if let Some(bound) = &entry.prepared {
        let Ok(reviewed) = app.backend.job(bound).await else {
            return false;
        };
        if reviewed.printer != printer.id || reviewed.state != JobState::Ready {
            return false;
        }
    }
    let Ok(job) = app.backend.job(&entry.job).await else {
        return false;
    };
    if job.state != JobState::Ready {
        return false;
    }
    if job.estimate.sliced && job.printer != printer.id {
        return sliced::fits(app, entry, &job.printer, &printer.id).await;
    }
    let saved = app.saved.lock().await;
    let Some(saved) = saved.get(&entry.job) else {
        return false;
    };
    presets_match(app, entry, saved, &job.printer, &printer.id)
}
// The printer must have the kind and presets this job was prepared with.
fn presets_match(app: &App, entry: &Entry, saved: &Saved, source: &str, printer: &str) -> bool {
    // Cura has files instead of preset names, so equal names alone do not match two printers.
    if app.backend.queue_setup(source) != app.backend.queue_setup(printer) {
        return false;
    }
    let Some((source_kind, source)) = app.backend.queue_profile(source) else {
        return false;
    };
    let Some((kind, target)) = app.backend.queue_profile(printer) else {
        return false;
    };
    let profile = saved
        .options
        .printer_profile
        .as_ref()
        .or(source.printer_profile.as_ref());
    source_kind == kind
        && profile == target.printer_profile.as_ref()
        && saved
            .options
            .print_profile
            .as_ref()
            .or(source.print_profile.as_ref())
            == target.print_profile.as_ref()
        && saved
            .options
            .filament_profile
            .as_ref()
            .or(source.filament_profile.as_ref())
            == target.filament_profile.as_ref()
        && entry.profile.as_ref().is_none_or(|p| Some(p) == profile)
        && entry.kind.as_ref().is_none_or(|k| k == &kind)
}
// Match a snapshot without holding the queue mutex, then validate the entire FIFO
// before using the result. A concurrent add, move, removal or dispatch requires a
// fresh match, including attempted printer reservations and prepared bindings.
async fn matched_queue(
    app: &App,
) -> (
    tokio::sync::MutexGuard<'_, Vec<Entry>>,
    Result<Vec<Proposal>, Problem>,
) {
    // A queue that keeps changing must not make matching retry forever: after a few
    // tries, match while holding the lock, as before.
    for _ in 0..3 {
        let snapshot = app.queue.lock().await.clone();
        let result = propose(app, &snapshot).await;
        let entries = app.queue.lock().await;
        if *entries == snapshot {
            return (entries, result);
        }
    }
    let entries = app.queue.lock().await;
    let result = propose(app, &entries).await;
    (entries, result)
}
async fn propose(app: &App, entries: &[Entry]) -> Result<Vec<Proposal>, Problem> {
    tokio::time::timeout(Duration::from_secs(30), propose_in(app, entries))
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Queue matching timed out. Read printer status and try proposals again.".into(),
            )
        })?
}
async fn propose_in(app: &App, entries: &[Entry]) -> Result<Vec<Proposal>, Problem> {
    let printers = app.backend.printers().await.map_err(backend_error)?;
    propose_for_printers(app, entries, &printers).await
}
async fn propose_for_printers(
    app: &App,
    entries: &[Entry],
    printers: &[Printer],
) -> Result<Vec<Proposal>, Problem> {
    let mut used = HashSet::new();
    // Reserve every attempted entry before FIFO matching, including entries moved
    // behind unattempted work. Idle telemetry can lag a Start already in flight.
    for entry in entries.iter().filter(|entry| entry.attempted) {
        if let Some(job) = &entry.prepared {
            used.insert(app.backend.job_printer(job).await.map_err(backend_error)?);
        }
    }
    let mut proposals = Vec::new();
    for entry in entries {
        let mut selected = None;
        let mut bed_reason = None;
        for printer in printers {
            if used.contains(&printer.id) {
                continue;
            }
            if matches(app, entry, printer).await {
                used.insert(printer.id.clone());
                selected = Some(printer.id.clone());
                break;
            }
            if bed_reason.is_none()
                && printer.needs_clearing == Some(true)
                && printer.needs_clearing_reason.is_some()
                && compatible(app, entry, printer).await
            {
                bed_reason = printer.needs_clearing_reason.clone();
            }
        }
        if selected.is_none() && bed_reason.is_none() && entry.reason.is_none() {
            bed_reason = sliced::waiting(app, entry).await;
        }
        proposals.push(Proposal {
            id: entry.id.clone(),
            reason: if selected.is_none() {
                Some(entry.reason.clone().or(bed_reason).unwrap_or_else(|| {
                    "No compatible idle printer with a cleared bed is available.".into()
                }))
            } else {
                None
            },
            printer: selected,
        });
    }
    Ok(proposals)
}
async fn clear_ready_reasons(app: &App, entries: &mut [Entry], proposals: &[Proposal]) {
    let mut changed = false;
    for entry in entries.iter_mut() {
        if !entry.attempted
            && entry.reason.is_some()
            && proposals
                .iter()
                .any(|p| p.id == entry.id && p.printer.is_some())
        {
            entry.reason = None;
            changed = true;
        }
    }
    if changed {
        // A diagnostic write must not turn a status read into a refusal.
        let _ = save(app, entries).await;
    }
}
pub(super) async fn proposals(State(app): State<Shared>) -> Result<Json<Vec<Proposal>>, Problem> {
    let (mut entries, proposals) = matched_queue(&app).await;
    let proposals = proposals?;
    clear_ready_reasons(&app, &mut entries, &proposals).await;
    Ok(Json(proposals))
}
pub(super) async fn proposals_request(
    State(app): State<Shared>,
    Query(view): Query<View>,
) -> Result<Response, Problem> {
    let Json(proposals) = proposals(State(app.clone())).await?;
    if !view.details {
        return Ok(Json(proposals).into_response());
    }
    // Matching just read every printer, so the bed checks below are as fresh as the proposals.
    let entries = app.queue.lock().await.clone();
    let mut known: HashMap<String, Details> = entries
        .iter()
        .map(|entry| entry.id.clone())
        .zip(describe(&app, &entries).await)
        .collect();
    let details = proposals
        .iter()
        .map(|proposal| {
            let mut details = known.remove(&proposal.id).unwrap_or_default();
            if proposal.printer.is_some() {
                details.bed_check = None;
            }
            details
        })
        .collect();
    Ok(Json(detailed(proposals, details)).into_response())
}
pub(super) async fn challenge(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Json(input): Json<Selection>,
) -> Result<impl IntoResponse, Problem> {
    let (mut entries, proposals) = matched_queue(&app).await;
    if !proposals?
        .iter()
        .any(|p| p.id == id && p.printer.as_ref() == Some(&input.printer))
    {
        return Err(refused(
            "Choose this entry's current proposed printer and confirm again.",
        ));
    }
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(missing)?;
    let source = app.backend.job(&entry.job).await.map_err(backend_error)?;
    let bound = if let Some(bound) = &entry.prepared {
        if app
            .backend
            .job_printer(bound)
            .await
            .map_err(backend_error)?
            != input.printer
        {
            return Err(refused("This entry is already reviewed for another printer. Remove it and queue the original job again."));
        }
        bound.clone()
    } else if source.printer == input.printer {
        entry.job.clone()
    } else if source.estimate.sliced && entry.file_model.is_none() {
        return Err(refused(
            "This file is already sliced, so it can only go to the printer it was added for. Choose that printer.",
        ));
    } else {
        if app.saved.lock().await.len() >= 5000 {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many saved jobs. Remove entries and wait for jobs to expire.".into(),
            ));
        }
        let options = app
            .saved
            .lock()
            .await
            .get(&entry.job)
            .ok_or_else(missing)?
            .options
            .clone();
        if options.slot_map.is_some() {
            return Err(refused(crate::slots::start::OTHER_PRINTER));
        }
        let storage = app.config.storage.clone();
        tokio::task::spawn_blocking(move || hardening::check_storage(&storage.data_dir, storage.max_data, storage.min_free))
            .await.map_err(internal)?.map_err(|_| (
                StatusCode::SERVICE_UNAVAILABLE,
                "The server has too little storage. Free space before preparing for another printer.".into(),
            ))?;
        let reviewed = app
            .backend
            .review_digest(Some(&entry.job))
            .await
            .map_err(backend_error)?
            .ok_or_else(|| refused("Prepare and review the original job again."))?;
        // A sliced file is sent as it is, so its copy must be the file that was reviewed.
        let unchanged = source.estimate.sliced.then_some(reviewed);
        let files = app
            .saved
            .lock()
            .await
            .get(&entry.job)
            .ok_or_else(missing)?
            .folder(&entry.job)
            .to_owned();
        let new_id = crate::new_job_id().map_err(internal)?;
        let dir = crate::job_dir(&app.config.storage.data_dir, &new_id).map_err(internal)?;
        // Matching may be seconds old, so both printers are compared again before preparing.
        let compared = entry.file_model.is_some().then(|| source.printer.clone());
        let preparation = async {
            let made = dir.clone();
            tokio::task::spawn_blocking(move || super::job_folders::create(&made))
                .await
                .map_err(internal)?
                .map_err(internal)?;
            let source = crate::job_dir(&app.config.storage.data_dir, &files).map_err(internal)?;
            let model = crate::upload::ModelKind::stored(&source);
            if model == crate::upload::ModelKind::Stl {
                app.backend
                    .check_stl(&input.printer, &options)
                    .map_err(backend_error)?;
            }
            let path = dir.join(model.file_name());
            tokio::fs::copy(source.join(model.file_name()), &path)
                .await
                .map_err(internal)?;
            if let Some(reviewed) = unchanged {
                let copied = crate::safety::file_bytes(&path)
                    .await
                    .map_err(backend_error)?;
                if crate::safety::hash(&copied) != reviewed {
                    return Err(refused(
                        "Prepared file changed. Prepare and review the job again.",
                    ));
                }
            }
            if let Some(source) = &compared {
                app.backend
                    .check_sliced(&files, &path, source, &input.printer, &options, true)
                    .await
                    .map_err(backend_error)?;
            }
            let checked = path.clone();
            let scratch = dir.join("check");
            let limits = app.config.storage.zip;
            // As for an upload: the run of binary G-code starts before it is unpacked.
            let run = match model {
                crate::upload::ModelKind::Bgcode => {
                    Some(app.runs.acquire().await.map_err(internal)?)
                }
                _ => None,
            };
            let turn = crate::upload::unpack_turn(model).await;
            tokio::task::spawn_blocking(move || {
                let _turn = turn;
                crate::upload::check_model_for_service(model, &checked, &scratch, limits)
            })
            .await
            .map_err(internal)?
            .map_err(validation_error)?;
            let _run = match run {
                Some(run) => run,
                None => app.runs.acquire().await.map_err(internal)?,
            };
            let estimate = app
                .backend
                .prepare(&new_id, &path, &input.printer, options.clone())
                .await
                .map_err(backend_error)?;
            Ok::<_, Problem>(keep_preview(estimate.preview, &dir).await)
        }
        .await;
        let preview = match preparation {
            Ok(preview) => preview,
            Err(error) => {
                let _ = app.backend.forget(&new_id).await;
                let _ = tokio::fs::remove_dir_all(&dir).await;
                return Err(error);
            }
        };
        app.saved.lock().await.insert(
            new_id.clone(),
            Saved {
                options,
                created: app.config.clock.now(),
                preview,
                files: None,
            },
        );
        new_id
    };
    app.backend
        .inherit_project(&entry.job, &bound)
        .await
        .map_err(backend_error)?;
    crate::projects::link::bind(&app.config.storage.data_dir, &entry.job, &bound)
        .await
        .map_err(internal)?;
    entry.prepared = Some(bound.clone());
    checkpoint(&app).await?;
    save(&app, &entries).await?;
    let challenge = app
        .confirmations
        .issue_with_clock(
            &app.backend,
            Intent {
                action: "start".into(),
                printer: input.printer,
                job: Some(bound),
            },
            app.config.clock.as_ref(),
            app.config.confirmation_ttl,
        )
        .await
        .map_err(backend_error)?;
    Ok((StatusCode::CREATED, Json(challenge)))
}
pub(super) async fn dispatch(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Job>, Problem> {
    let (mut entries, proposals) = matched_queue(&app).await;
    let index = entries
        .iter()
        .position(|e| e.id == id)
        .ok_or_else(missing)?;
    let entry = entries.get(index).ok_or_else(missing)?.clone();
    let checked = async {
        confirmation_header(&headers)?;
        if entry.attempted {
            return Err(maybe_started(DISPATCH_TRIED));
        }
        let bound = entry
            .prepared
            .as_deref()
            .ok_or_else(|| refused("Request a queue confirmation before dispatch."))?;
        let printer = app
            .backend
            .job_printer(bound)
            .await
            .map_err(backend_error)?;
        if !proposals?
            .iter()
            .any(|p| p.id == id && p.printer.as_ref() == Some(&printer))
        {
            return Err(refused(
                "The proposed printer changed. Ask for a new queue confirmation.",
            ));
        }
        confirm(&app, &headers, request, "start", bound).await?;
        if let Some(saved) = app.saved.lock().await.get_mut(bound) {
            saved.created = app.config.clock.now();
        }
        checkpoint(&app).await?;
        if let Some(current) = entries.get_mut(index) {
            current.attempted = true;
            current.reason = None;
        }
        // Fail closed before any backend attempt, including across process loss.
        save(&app, &entries).await?;
        Ok(bound.to_string())
    }
    .await;
    let bound = match checked {
        Ok(bound) => bound,
        Err(error) => {
            if let Some(current) = entries.get_mut(index) {
                current.reason = Some(reason(&error));
            }
            save(&app, &entries).await?;
            return Err(error);
        }
    };
    // Keep queue and command locks independent while a printer waits for its outcome.
    drop(entries);
    let result = app.backend.start(&bound).await;
    let kept = checkpoint(&app).await;
    let mut entries = app.queue.lock().await;
    match result {
        Ok(job) => {
            entries.retain(|e| e.id != id);
            // The printer accepted Start: never report a save problem as a failed Start.
            let saved = save(&app, &entries).await;
            crate::log_action("start", &job);
            kept.and(saved)
                .map_err(|_| sent_action_save_error("start"))?;
            Ok(Json(job))
        }
        Err(error) => {
            if let Some(current) = entries.iter_mut().find(|e| e.id == id) {
                record_start_failure(current, &error);
            }
            let error = backend_error(error);
            if let Some(current) = entries.iter_mut().find(|e| e.id == id) {
                current.reason = Some(reason(&error));
            }
            // The printer's own error matters more than a failed save.
            let _ = save(&app, &entries).await;
            Err(error)
        }
    }
}

fn queue_error() -> Problem {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Cannot read queue.json. Check the private data folder and restore a valid backup.".into(),
    )
}
fn parse_queue(bytes: &[u8]) -> Result<Vec<Entry>, Problem> {
    if bytes.len() > 16 << 20 {
        return Err(queue_error());
    }
    let entries: Vec<Entry> = serde_json::from_slice(bytes).map_err(|_| queue_error())?;
    if entries.len() > 5000 {
        return Err(queue_error());
    }
    for entry in &entries {
        crate::validate_job_id(&entry.id).map_err(|_| queue_error())?;
        crate::validate_job_id(&entry.job).map_err(|_| queue_error())?;
        if let Some(id) = &entry.prepared {
            crate::validate_job_id(id).map_err(|_| queue_error())?;
        }
    }
    Ok(entries)
}
#[doc(hidden)]
pub fn fuzz_queue(bytes: &[u8]) {
    let _ = parse_queue(bytes);
}

#[cfg(test)]
mod state_parser_tests {
    use super::*;
    #[test]
    fn malformed_state_messages() {
        for bytes in [
            b"{".as_slice(),
            b"false",
            b"{\"version\":999}",
            &vec![b' '; (16 << 20) + 1],
        ] {
            let result = parse_queue(bytes);
            assert_eq!(
                result.err().unwrap().1.message,
                "Cannot read queue.json. Check the private data folder and restore a valid backup."
            );
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    fn entry(job: &str) -> Entry {
        Entry {
            id: "a".repeat(32),
            job: job.into(),
            target: "any".into(),
            profile: None,
            kind: None,
            reason: None,
            prepared: None,
            attempted: false,
            copy: None,
            file_model: None,
        }
    }
    #[test]
    fn reason_preserves_complete_utf8_up_to_byte_limit() {
        let text = format!("{}é", "x".repeat(1022));
        assert_eq!(reason(&refused(&format!("{text}tail"))), text);
        assert_eq!(
            reason(&refused(&format!("{}é", "x".repeat(1023)))),
            "x".repeat(1023)
        );
    }
    #[test]
    fn queue_count_limit_and_one_past() {
        let mut entries = vec![entry(&"b".repeat(32)); 5000];
        assert_eq!(
            parse_queue(&serde_json::to_vec(&entries).unwrap())
                .unwrap()
                .len(),
            5000
        );
        entries.push(entry(&"b".repeat(32)));
        assert_eq!(
            parse_queue(&serde_json::to_vec(&entries).unwrap())
                .err()
                .unwrap(),
            queue_error()
        );
    }
    #[test]
    fn parser_accepts_byte_limit_and_rejects_larger_valid_json() {
        let mut bytes = b"[]".to_vec();
        bytes.resize(16 << 20, b' ');
        assert!(parse_queue(&bytes).unwrap().is_empty());
        bytes.push(b' ');
        assert_eq!(parse_queue(&bytes).err().unwrap(), queue_error());
    }
    #[tokio::test]
    async fn save_accepts_exact_byte_limit() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let mut e = entry(&"b".repeat(32));
        e.reason = Some(String::new());
        let overhead = serde_json::to_vec(&[e.clone()]).unwrap().len();
        e.reason = Some("x".repeat((16 << 20) - overhead));
        save(&app, &[e]).await.unwrap();
        let bytes = tokio::fs::read(dir.path().join("queue.json"))
            .await
            .unwrap();
        assert_eq!(bytes.len(), 16 << 20);
        assert_eq!(parse_queue(&bytes).unwrap().len(), 1);
    }
    #[tokio::test]
    async fn add_accepts_exact_field_limit() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let id = "b".repeat(32);
        app.saved.lock().await.insert(
            id.clone(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let profile = "x".repeat(256);
        assert!(add(
            State(app.clone()),
            Json(Add {
                job: id,
                target: "any".into(),
                profile: Some(profile.clone()),
                kind: None,
                copies: None,
            })
        )
        .await
        .is_ok());
        let entries = load(&app).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].profile.as_ref(), Some(&profile));
    }
    #[tokio::test]
    async fn matching_requires_start_control_and_unattempted_entry() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        app.saved.lock().await.insert(
            "profiled".into(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let mut e = entry("profiled");
        let mut printer = crate::backend::coverage_tests::printer();
        printer.id = "profiled".into();
        assert!(matches(&app, &e, &printer).await);
        printer.controls = vec!["clear".into()];
        assert!(!matches(&app, &e, &printer).await);
        printer.controls.push("start".into());
        e.attempted = true;
        assert!(!matches(&app, &e, &printer).await);
    }
    #[tokio::test]
    async fn start_failure_releases_only_proven_unsent_reservations() {
        for error in [
            Error::NotSent("Nothing was sent. Read fresh status and confirm again.".into()),
            Error::Refused("Read status before another action.".into()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let app = super::super::coverage_tests::app(dir.path());
            let job = "b".repeat(32);
            let mut e = entry(&job);
            e.prepared = Some(job);
            e.attempted = true;
            let unsent = matches!(error, Error::NotSent(_));
            record_start_failure(&mut e, &error);
            let problem = backend_error(error);
            e.reason = Some(reason(&problem));
            assert_eq!(problem.1.not_sent, unsent);
            save(&app, &[e]).await.unwrap();
            drop(app);
            let restarted = super::super::coverage_tests::app(dir.path());
            let restored = load(&restarted).await.unwrap();
            assert_eq!(restored.len(), 1);
            assert_eq!(restored[0].attempted, !unsent);
            assert_eq!(
                restored[0].reason.as_deref(),
                Some(problem.1.message.as_str())
            );
        }
    }
    #[tokio::test]
    async fn restart_after_unsent_dispatch_keeps_last_durable_reservation() {
        for saved_refusal in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let app = super::super::coverage_tests::app(dir.path());
            let job = "b".repeat(32);
            let mut e = entry(&job);
            e.prepared = Some(job.clone());
            e.attempted = true;
            // Dispatch writes this reservation before calling Start.
            save(&app, &[e.clone()]).await.unwrap();
            record_start_failure(&mut e, &Error::NotSent("Nothing was sent.".into()));
            if saved_refusal {
                save(&app, &[e]).await.unwrap();
            }
            drop(app);
            let restarted = super::super::coverage_tests::app(dir.path());
            let restored = load(&restarted).await.unwrap();
            assert_eq!(restored.len(), 1);
            assert_eq!(restored[0].job, job);
            assert_eq!(restored[0].prepared.as_deref(), Some(job.as_str()));
            assert_eq!(restored[0].attempted, !saved_refusal);
            let id = restored[0].id.clone();
            *restarted.queue.lock().await = restored;
            let mut headers = HeaderMap::new();
            headers.insert("Plugin-Confirmation", "a".repeat(64).parse().unwrap());
            let error = dispatch(
                State(restarted.clone()),
                Path(id),
                headers,
                Request::new(axum::body::Body::empty()),
            )
            .await
            .unwrap_err();
            let expected = if saved_refusal {
                refused("The proposed printer changed. Ask for a new queue confirmation.")
            } else {
                maybe_started(DISPATCH_TRIED)
            };
            assert_eq!(error, expected);
            assert_eq!(load(&restarted).await.unwrap()[0].attempted, !saved_refusal);
        }
    }

    #[tokio::test]
    async fn dispatch_refuses_entry_without_matching_printer_before_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        // Dispatch persists refusals, so both job IDs must pass queue reload validation.
        let job = "b".repeat(32);
        let mut e = entry(&job);
        e.prepared = Some(job.clone());
        let id = e.id.clone();
        app.queue.lock().await.push(e);
        let mut headers = HeaderMap::new();
        headers.insert("Plugin-Confirmation", "a".repeat(64).parse().unwrap());
        let error = tokio::time::timeout(
            Duration::from_secs(30),
            dispatch(
                State(app.clone()),
                Path(id),
                headers,
                Request::new(axum::body::Body::empty()),
            ),
        )
        .await
        .expect("dispatch must not hang")
        .unwrap_err();
        assert_eq!(
            error,
            refused("The proposed printer changed. Ask for a new queue confirmation.")
        );
        let entries = load(&app).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].job, job);
        assert_eq!(entries[0].prepared.as_deref(), Some(job.as_str()));
        assert!(!entries[0].attempted);
        assert_eq!(entries[0].reason.as_deref(), Some(error.1.message.as_str()));
    }
    #[tokio::test]
    async fn direct_start_refuses_original_and_prepared_queue_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let mut e = entry("original");
        e.prepared = Some("prepared".into());
        app.queue.lock().await.push(e);
        for id in ["original", "prepared"] {
            let error = super::super::start(
                State(app.clone()),
                Path(id.into()),
                HeaderMap::new(),
                Request::new(axum::body::Body::empty()),
            )
            .await
            .unwrap_err();
            assert_eq!(
                error,
                (
                    StatusCode::CONFLICT,
                    "This job belongs to the queue. Use queue dispatch.".into()
                )
            );
        }
        assert!(!app.queue.lock().await[0].attempted);
        assert!(!dir.path().join("queue.json").exists());
    }
    #[tokio::test]
    async fn matching_rejects_unready_unbound_and_missing_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let mut printer = crate::backend::coverage_tests::printer();
        let mut e = entry("ready");
        e.attempted = true;
        assert!(!matches(&app, &e, &printer).await);
        e.attempted = false;
        e.prepared = Some("ready".into());
        printer.id = "other".into();
        assert!(!matches(&app, &e, &printer).await);
        printer.id = "p".into();
        e.prepared = None;
        for job in ["missing", "done", "ready", "profiled"] {
            e.job = job.into();
            assert!(!matches(&app, &e, &printer).await);
        }
    }
    #[tokio::test]
    async fn add_refuses_duplicates_untracked_jobs_and_unconfigured_targets() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let id = "b".repeat(32);
        app.queue.lock().await.push(entry(&id));
        let input = || {
            Json(Add {
                job: id.clone(),
                target: "p".into(),
                profile: None,
                kind: None,
                copies: None,
            })
        };
        assert_eq!(
            add(State(app.clone()), input()).await.err().unwrap(),
            refused("This job is already queued.")
        );
        app.queue.lock().await.clear();
        assert_eq!(
            add(State(app.clone()), input()).await.err().unwrap(),
            refused("Queue a prepared, ready service job.")
        );
        app.saved.lock().await.insert(
            id.clone(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        assert_eq!(
            add(State(app.clone()), input()).await.err().unwrap(),
            bad("Choose a configured printer or any.")
        );
        assert!(app.queue.lock().await.is_empty());
    }
    #[tokio::test]
    async fn oversized_queue_state_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let mut e = entry("ready");
        e.reason = Some("x".repeat(16 << 20));
        assert_eq!(
            save(&app, &[e]).await,
            Err(internal("queue state capacity"))
        );
        assert!(!dir.path().join("queue.json").exists());
    }
}

#[cfg(test)]
mod lifecycle_gap_tests {
    use super::*;
    #[tokio::test]
    async fn saved_source_is_required_for_matching() {
        let dir = tempfile::tempdir().unwrap();
        let app = super::super::coverage_tests::app(dir.path());
        let mut printer = crate::backend::coverage_tests::printer();
        printer.id = "profiled".into();
        let entry = Entry {
            id: "a".repeat(32),
            job: "profiled".into(),
            target: "any".into(),
            profile: None,
            kind: None,
            reason: None,
            prepared: None,
            attempted: false,
            copy: None,
            file_model: None,
        };
        assert!(!matches(&app, &entry, &printer).await);
        app.saved.lock().await.insert(
            "profiled".into(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        assert!(matches(&app, &entry, &printer).await);
    }
}

#[cfg(test)]
mod cross_printer_tests {
    use super::*;
    fn entry() -> Entry {
        Entry {
            id: "a".repeat(32),
            job: "ready".into(),
            target: "any".into(),
            profile: None,
            kind: None,
            reason: None,
            prepared: None,
            attempted: false,
            copy: None,
            file_model: None,
        }
    }
    fn app(dir: &std::path::Path, stall: bool) -> Shared {
        let mut app = super::super::coverage_tests::app_with(
            dir,
            Arc::new(crate::backend::coverage_tests::Matching { stall }),
        );
        let raw = app.raw.clone();
        Arc::get_mut(&mut app).unwrap().backend = Arc::new(crate::safety::Safety::new(raw).timing(
            Arc::new(WallClock),
            Duration::from_secs(60),
            Duration::from_secs(300),
        ));
        app
    }
    async fn saved(app: &App) {
        app.saved.lock().await.insert(
            "ready".into(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
    }
    // Each telemetry read waits for an explicit permit, so mutations happen after
    // the snapshot and before its validation without relying on scheduler timing.
    struct Changing {
        reads: tokio::sync::mpsc::UnboundedSender<()>,
        release: tokio::sync::Semaphore,
        starts: std::sync::atomic::AtomicUsize,
    }
    impl crate::backend::Backend for Changing {
        fn queue_profile(&self, _: &str) -> Option<(String, Options)> {
            Some(("synthetic".into(), Options::default()))
        }
        fn bed_ready(&self, _: &str, _: Option<&str>) -> bool {
            true
        }
        fn printers(&self) -> crate::backend::Reply<'_, Vec<Printer>> {
            Box::pin(async move {
                self.reads.send(()).unwrap();
                self.release.acquire().await.unwrap().forget();
                let mut printer = crate::backend::coverage_tests::printer();
                printer.id = "profiled".into();
                Ok(vec![printer])
            })
        }
        fn prepare<'a>(
            &'a self,
            _: &'a str,
            _: &'a std::path::Path,
            _: &'a str,
            _: Options,
        ) -> crate::backend::Reply<'a, crate::backend::Estimate> {
            Box::pin(async { Ok(crate::backend::Estimate::default()) })
        }
        fn start<'a>(&'a self, _: &'a str) -> crate::backend::Reply<'a, Job> {
            self.starts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn cancel<'a>(&'a self, _: &'a str) -> crate::backend::Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn pause<'a>(&'a self, _: &'a str) -> crate::backend::Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn resume<'a>(&'a self, _: &'a str) -> crate::backend::Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn job<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, Job> {
            crate::backend::Backend::job(&crate::backend::coverage_tests::Bare, id)
        }
        fn forget<'a>(&'a self, _: &'a str) -> crate::backend::Reply<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }
    fn changing(
        dir: &std::path::Path,
    ) -> (
        Shared,
        Arc<Changing>,
        tokio::sync::mpsc::UnboundedReceiver<()>,
    ) {
        let (reads, receiver) = tokio::sync::mpsc::unbounded_channel();
        let backend = Arc::new(Changing {
            reads,
            release: tokio::sync::Semaphore::new(0),
            starts: std::sync::atomic::AtomicUsize::new(0),
        });
        let app = super::super::coverage_tests::app_with(dir, backend.clone());
        (app, backend, receiver)
    }
    async fn next_read(reads: &mut tokio::sync::mpsc::UnboundedReceiver<()>) {
        tokio::time::timeout(Duration::from_secs(5), reads.recv())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn changing_every_snapshot_falls_back_after_three_attempts() {
        let dir = tempfile::tempdir().unwrap();
        let (app, backend, mut reads) = changing(dir.path());
        saved(&app).await;
        app.queue.lock().await.push(entry());
        let started = tokio::time::Instant::now();
        let matching = tokio::spawn({
            let app = app.clone();
            async move {
                let (entries, result) = matched_queue(&app).await;
                (entries.clone(), result.unwrap())
            }
        });
        for attempt in 0..3 {
            next_read(&mut reads).await;
            app.queue.lock().await[0].reason = Some(format!("Changed {attempt}"));
            backend.release.add_permits(1);
        }
        next_read(&mut reads).await;
        assert!(
            app.queue.try_lock().is_err(),
            "Fourth match must hold the queue"
        );
        backend.release.add_permits(1);
        let (entries, proposals) = tokio::time::timeout(Duration::from_secs(5), matching)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entries[0].reason.as_deref(), Some("Changed 2"));
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].id, entries[0].id);
        assert_eq!(proposals[0].printer.as_deref(), Some("profiled"));
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(reads.try_recv().is_err(), "Only four matches are needed");
    }

    #[tokio::test(start_paused = true)]
    async fn dispatch_rematches_removed_entry_and_changed_printer() {
        for removed in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (app, backend, mut reads) = changing(dir.path());
            saved(&app).await;
            let mut queued = entry();
            queued.prepared = Some("profiled".into());
            app.queue.lock().await.push(queued.clone());
            let mut headers = HeaderMap::new();
            headers.insert("Plugin-Confirmation", "a".repeat(64).parse().unwrap());
            let dispatching = tokio::spawn(dispatch(
                State(app.clone()),
                Path(queued.id.clone()),
                headers,
                Request::new(axum::body::Body::empty()),
            ));
            next_read(&mut reads).await;
            if removed {
                remove(State(app.clone()), Path(queued.id.clone()))
                    .await
                    .unwrap();
                let mut replacement = entry();
                replacement.id = "b".repeat(32);
                app.queue.lock().await.push(replacement);
            } else {
                app.queue.lock().await[0].target = "another".into();
            }
            backend.release.add_permits(1);
            next_read(&mut reads).await;
            backend.release.add_permits(1);
            let result = tokio::time::timeout(Duration::from_secs(5), dispatching)
                .await
                .unwrap()
                .unwrap();
            let expected = if removed {
                missing()
            } else {
                refused("The proposed printer changed. Ask for a new queue confirmation.")
            };
            assert_eq!(result.err().unwrap(), expected);
            assert_eq!(backend.starts.load(std::sync::atomic::Ordering::SeqCst), 0);
            let queue = app.queue.lock().await;
            assert_eq!(queue.len(), 1);
            assert!(!queue[0].attempted);
            assert_eq!(
                queue[0].id,
                if removed { "b".repeat(32) } else { queued.id }
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retry_reserves_printer_for_newly_attempted_entry_behind_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let (app, backend, mut reads) = changing(dir.path());
        saved(&app).await;
        app.queue.lock().await.push(entry());
        let matching = tokio::spawn(proposals(State(app.clone())));
        next_read(&mut reads).await;
        let mut attempted = entry();
        attempted.id = "b".repeat(32);
        attempted.attempted = true;
        attempted.prepared = Some("profiled".into());
        app.queue.lock().await.push(attempted);
        backend.release.add_permits(1);
        next_read(&mut reads).await;
        backend.release.add_permits(1);
        let Json(rows) = tokio::time::timeout(Duration::from_secs(5), matching)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, entry().id);
        assert!(rows.iter().all(|row| row.printer.is_none()));
        assert!(app.queue.lock().await[1].attempted);
        assert_eq!(backend.starts.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn matching_deadline_returns_specific_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), true);
        assert_eq!(
            propose(&app, &[entry()]).await.err().unwrap(),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Queue matching timed out. Read printer status and try proposals again.".into()
            )
        );
        assert!(app.queue.lock().await.is_empty());
    }
    #[tokio::test(start_paused = true)]
    async fn stalled_matching_does_not_serialize_queue_requests() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), true);
        let mut queued = entry();
        queued.job = "b".repeat(32);
        queued.prepared = Some(queued.job.clone());
        app.queue.lock().await.push(queued.clone());
        let started = tokio::time::Instant::now();
        let read = tokio::spawn(proposals(State(app.clone())));
        tokio::task::yield_now().await;
        let Json(rows) = tokio::time::timeout(Duration::from_secs(1), list(State(app.clone())))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        // Duplicate validation must remain available even while status never replies.
        let added = tokio::time::timeout(
            Duration::from_secs(1),
            add(
                State(app.clone()),
                Json(Add {
                    job: queued.job.clone(),
                    target: "any".into(),
                    profile: None,
                    kind: None,
                    copies: None,
                }),
            ),
        )
        .await
        .unwrap();
        assert!(matches!(added, Err(error) if error == refused("This job is already queued.")));
        let other = app.clone();
        let job = "c".repeat(32);
        other.saved.lock().await.insert(
            job.clone(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let added = tokio::time::timeout(
            Duration::from_secs(1),
            add(
                State(other),
                Json(Add {
                    job,
                    target: "any".into(),
                    profile: None,
                    kind: None,
                    copies: None,
                }),
            ),
        )
        .await
        .unwrap();
        assert!(added.is_ok());
        // Restore the snapshot before the stalled read completes, so its deadline
        // can be compared directly with a dispatch's independent status deadline.
        app.queue.lock().await.truncate(1);
        let mut headers = HeaderMap::new();
        headers.insert("Plugin-Confirmation", "a".repeat(64).parse().unwrap());
        let dispatched = tokio::spawn(dispatch(
            State(app.clone()),
            Path(queued.id),
            headers,
            Request::new(axum::body::Body::empty()),
        ));
        tokio::task::yield_now().await;
        // Both reads get their own deadline rather than waiting 30 seconds for
        // the other's queue lock before starting their status request.
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(read.await.unwrap().is_err());
        assert!(dispatched.await.unwrap().is_err());
        assert_eq!(started.elapsed(), Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn confirmed_stop_and_cancel_ignore_held_queue_lock() {
        for action in ["stop", "cancel"] {
            let dir = tempfile::tempdir().unwrap();
            let config = toml::from_str(
                "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\nexternal_job='Synthetic part'\n",
            ).unwrap();
            let raw = Arc::new(
                crate::simulated::Simulated::new(
                    config,
                    Arc::new(crate::simulated::SystemClock::default()),
                )
                .unwrap(),
            );
            let app = super::super::coverage_tests::app_with(dir.path(), raw.clone());
            let id = "a".repeat(32);
            if action == "cancel" {
                let input = dir.path().join("synthetic.3mf");
                std::fs::write(&input, b"synthetic input").unwrap();
                raw.prepare(&id, &input, "demo", Options::default())
                    .await
                    .unwrap();
            }
            let challenge = app
                .confirmations
                .issue_with_clock(
                    &app.backend,
                    Intent {
                        action: action.into(),
                        printer: "demo".into(),
                        job: (action == "cancel").then(|| id.clone()),
                    },
                    app.config.clock.as_ref(),
                    app.config.confirmation_ttl,
                )
                .await
                .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("Plugin-Confirmation", "b".repeat(64).parse().unwrap());
            let request = Request::builder()
                .uri(format!("/?confirmation={}", challenge.id))
                .body(axum::body::Body::empty())
                .unwrap();
            let _queue = app.queue.lock().await;
            // Confirmed commands must reach the synthetic backend and return
            // successfully without acquiring the queue mutex at any stage.
            tokio::time::timeout(Duration::from_secs(1), async {
                if action == "stop" {
                    let _ = super::super::stop(
                        State(app.clone()),
                        Path("demo".into()),
                        headers,
                        request,
                    )
                    .await
                    .unwrap();
                } else {
                    let _ = super::super::cancel(State(app.clone()), Path(id), headers, request)
                        .await
                        .unwrap();
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn changed_fifo_is_rematched_before_returning_guard() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), true);
        app.queue.lock().await.push(entry());
        let matching = tokio::spawn({
            let app = app.clone();
            async move {
                let (entries, result) = matched_queue(&app).await;
                (entries.clone(), result.is_err())
            }
        });
        tokio::task::yield_now().await;
        app.queue.lock().await.clear();
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        assert!(
            !matching.is_finished(),
            "Changed FIFO must be matched again"
        );
        tokio::time::advance(Duration::from_secs(30)).await;
        let (entries, failed) = matching.await.unwrap();
        assert!(entries.is_empty());
        assert!(failed);
    }

    #[tokio::test]
    async fn proposals_clear_persisted_refusal_and_keep_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), false);
        saved(&app).await;
        let mut refused = entry();
        refused.reason = Some("Nothing was sent. Review again.".into());
        let mut later = entry();
        later.id = "b".repeat(32);
        *app.queue.lock().await = vec![refused, later];
        // Listing is a plain read: it neither reads printers nor rewrites the queue.
        let Json(rows) = list(State(app.clone())).await;
        assert!(rows[0].reason.is_some());
        let Json(proposed) = proposals(State(app.clone())).await.unwrap();
        assert!(app.queue.lock().await[0].reason.is_none());
        let stored = tokio::fs::read(dir.path().join("queue.json"))
            .await
            .unwrap();
        // The synthetic entries use short job names, so read the file without ID checks.
        let stored: Vec<Entry> = serde_json::from_slice(&stored).unwrap();
        assert!(stored[0].reason.is_none());
        assert_eq!(proposed[0].printer.as_deref(), Some("profiled"));
        assert!(proposed[0].reason.is_none());
        assert!(proposed[1].printer.is_none());
    }

    #[tokio::test]
    async fn ready_reason_refresh_preserves_uncertain_attempt_and_waiting_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), false);
        saved(&app).await;
        for attempted in [false, true] {
            let mut refused = entry();
            refused.reason = Some("Read the tracked job.".into());
            refused.attempted = attempted;
            refused.prepared = Some("profiled".into());
            if !attempted {
                refused.target = "another".into();
            }
            *app.queue.lock().await = vec![refused];
            let _ = proposals(State(app.clone())).await;
            let rows = app.queue.lock().await.clone();
            assert_eq!(rows[0].reason.as_deref(), Some("Read the tracked job."));
            assert_eq!(rows[0].attempted, attempted);
        }
    }

    #[tokio::test]
    async fn attempted_entry_reserves_printer() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), false);
        saved(&app).await;
        let mut attempted = entry();
        attempted.attempted = true;
        attempted.prepared = Some("profiled".into());
        let proposals = propose(&app, &[attempted, entry()]).await.unwrap();
        assert!(proposals.iter().all(|p| p.printer.is_none()));
        assert_eq!(
            proposals[1].reason.as_deref(),
            Some("No compatible idle printer with a cleared bed is available.")
        );
    }
    #[tokio::test]
    async fn only_unsent_failure_releases_printer_for_proposals() {
        for error in [
            Error::NotSent("Nothing was sent.".into()),
            Error::Unavailable,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path(), false);
            saved(&app).await;
            let mut attempted = entry();
            attempted.attempted = true;
            attempted.prepared = Some("profiled".into());
            let unsent = matches!(error, Error::NotSent(_));
            record_start_failure(&mut attempted, &error);
            let proposals = propose(&app, &[attempted, entry()]).await.unwrap();
            assert_eq!(proposals.iter().any(|p| p.printer.is_some()), unsent);
        }
    }
    #[tokio::test]
    async fn proposals_explain_bed_checks_and_preserve_other_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), false);
        saved(&app).await;
        let mut printer = crate::backend::coverage_tests::printer();
        printer.id = "profiled".into();
        printer.needs_clearing = Some(true);
        let generic = "No compatible idle printer with a cleared bed is available.";
        for reason in [
            Some("Stop was sent. Check the bed, then confirm it is clear."),
            Some("A started job was cancelled. Check the bed, then confirm it is clear."),
            Some("The service restarted. Check the bed, then confirm it is clear."),
            None,
        ] {
            printer.needs_clearing_reason = reason.map(str::to_owned);
            let entries = [entry()];
            let proposals = propose_for_printers(&app, &entries, std::slice::from_ref(&printer))
                .await
                .unwrap();
            assert!(proposals[0].printer.is_none());
            assert_eq!(
                proposals[0].reason.as_deref(),
                Some(reason.unwrap_or(generic))
            );

            let mut refused = entry();
            refused.reason = Some("Keep this refusal.".into());
            let entries = [refused];
            let proposals = propose_for_printers(&app, &entries, std::slice::from_ref(&printer))
                .await
                .unwrap();
            assert_eq!(proposals[0].reason.as_deref(), Some("Keep this refusal."));
        }
        printer.needs_clearing_reason = Some("Check the bed.".into());
        for case in [
            "target",
            "profile",
            "kind",
            "attempted",
            "busy",
            "controls",
            "reserved",
        ] {
            let mut e = entry();
            let mut p = printer.clone();
            let mut entries = Vec::new();
            match case {
                "target" => e.target = "another".into(),
                "profile" => e.profile = Some("another".into()),
                "kind" => e.kind = Some("another".into()),
                "attempted" => e.attempted = true,
                "busy" => p.state = PrinterState::Busy,
                "controls" => p.controls.clear(),
                "reserved" => {
                    let mut reserved = entry();
                    reserved.attempted = true;
                    reserved.prepared = Some("profiled".into());
                    entries.push(reserved);
                }
                _ => unreachable!(),
            }
            entries.push(e);
            let proposals = propose_for_printers(&app, &entries, &[p]).await.unwrap();
            assert_eq!(
                proposals.last().unwrap().reason.as_deref(),
                Some(generic),
                "{case}"
            );
        }
        let mut clear = printer.clone();
        clear.needs_clearing = Some(false);
        let proposals = propose_for_printers(&app, &[entry()], &[printer, clear])
            .await
            .unwrap();
        assert_eq!(proposals[0].printer.as_deref(), Some("profiled"));
        assert!(proposals[0].reason.is_none());
    }
    #[tokio::test]
    async fn failed_repreparation_removes_new_directory_and_keeps_original() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), false);
        let original = "b".repeat(32);
        let source = crate::job_dir(dir.path(), &original).unwrap();
        tokio::fs::create_dir(&source).await.unwrap();
        let path = source.join("input.3mf");
        tokio::fs::write(&path, b"synthetic invalid archive")
            .await
            .unwrap();
        app.backend
            .prepare(&original, &path, "p", Options::default())
            .await
            .unwrap();
        app.saved.lock().await.insert(
            original.clone(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let mut e = entry();
        e.job = original.clone();
        app.queue.lock().await.push(e);
        let error = challenge(
            State(app.clone()),
            Path("a".repeat(32)),
            Json(Selection {
                printer: "profiled".into(),
            }),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error, bad("Choose a 3MF zip file."));
        assert!(path.exists());
        assert_eq!(app.saved.lock().await.len(), 1);
        assert!(app.queue.lock().await[0].prepared.is_none());
        let mut files = tokio::fs::read_dir(dir.path()).await.unwrap();
        let mut directories = Vec::new();
        while let Some(file) = files.next_entry().await.unwrap() {
            if file.file_type().await.unwrap().is_dir() {
                directories.push(file.file_name());
            }
        }
        assert_eq!(directories, vec![std::ffi::OsString::from(original)]);
    }
    #[tokio::test]
    async fn challenge_refuses_capacity_storage_and_missing_review() {
        // dutchman-serve checks free space only on Unix; Windows ignores min_free.
        let cases: &[&str] = if cfg!(unix) {
            &["capacity", "storage", "review"]
        } else {
            &["capacity", "review"]
        };
        for &case in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut app = app(dir.path(), false);
            if case == "storage" {
                Arc::get_mut(&mut app).unwrap().config.storage.min_free = u64::MAX;
            }
            saved(&app).await;
            if case == "capacity" {
                for n in 0..5000 {
                    app.saved.lock().await.insert(
                        format!("{n:032x}"),
                        Saved {
                            options: Options::default(),
                            created: Duration::ZERO,
                            preview: None,
                            files: None,
                        },
                    );
                }
            }
            app.queue.lock().await.push(entry());
            let error = challenge(
                State(app.clone()),
                Path("a".repeat(32)),
                Json(Selection {
                    printer: "profiled".into(),
                }),
            )
            .await
            .err()
            .unwrap();
            let expected = match case {
                "capacity" => (StatusCode::SERVICE_UNAVAILABLE,
                    "Too many saved jobs. Remove entries and wait for jobs to expire.".into()),
                "storage" => (StatusCode::SERVICE_UNAVAILABLE,
                    "The server has too little storage. Free space before preparing for another printer.".into()),
                _ => refused("Prepare and review the original job again."),
            };
            assert_eq!(error, expected);
            assert!(app.queue.lock().await[0].prepared.is_none());
            assert!(!app.queue.lock().await[0].attempted);
        }
    }
}

#[cfg(test)]
mod damage_regressions {
    use super::*;
    #[test]
    fn damaged_queue_state_fails_closed() {
        for bytes in [b"{".to_vec(), b"false".to_vec(), Vec::new()] {
            assert!(parse_queue(&bytes).is_err());
        }
        for wrong_type in [false, true] {
            let mut value = serde_json::json!([{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","job":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","target":"any","attempted":false}]);
            assert!(parse_queue(&serde_json::to_vec(&value).unwrap()).is_ok());
            if wrong_type {
                value[0]["attempted"] = serde_json::json!("no");
            } else {
                value[0]["future"] = serde_json::json!(true);
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            assert_eq!(parse_queue(&bytes).is_err(), wrong_type);
        }
    }
}

#[cfg(test)]
mod cura_matching_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::backend::{coverage_tests::Bare, Backend, Estimate, Reply};

    /// Real configuration behind a job that was prepared for printer `a`.
    struct Prepared(crate::simulated::Simulated);
    macro_rules! unused {
        ($($name:ident),*) => {$(
            fn $name<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
                Box::pin(async { Err(Error::Unavailable) })
            }
        )*};
    }
    impl Backend for Prepared {
        fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
            self.0.queue_profile(printer)
        }
        fn queue_setup(&self, printer: &str) -> Option<String> {
            self.0.queue_setup(printer)
        }
        fn printers(&self) -> Reply<'_, Vec<Printer>> {
            self.0.printers()
        }
        fn prepare<'a>(
            &'a self,
            _: &'a str,
            _: &'a std::path::Path,
            _: &'a str,
            _: Options,
        ) -> Reply<'a, Estimate> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Box::pin(async move {
                let mut job = Bare.job(id).await?;
                job.printer = "a".into();
                job.state = JobState::Ready;
                Ok(job)
            })
        }
        fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        unused!(start, cancel, pause, resume);
    }

    #[tokio::test]
    async fn printers_match_only_with_the_same_cura_files_in_the_same_order() {
        let dir = tempfile::tempdir().unwrap();
        // The engine is looked up but never run; any executable serves.
        let engine = std::env::current_exe().unwrap();
        let mut text = String::from("[backend]\nkind='simulated'\nslice=true\n");
        for (name, definition, settings) in [
            ("one", "Cargo.toml", "'Cargo.toml','src/lib.rs'"),
            ("same", "Cargo.toml", "'Cargo.toml','src/lib.rs'"),
            ("definition", "src/lib.rs", "'Cargo.toml','src/lib.rs'"),
            ("settings", "Cargo.toml", "'Cargo.toml'"),
            ("order", "Cargo.toml", "'src/lib.rs','Cargo.toml'"),
        ] {
            text.push_str(&format!("[slicers.{name}]\nkind='cura'\npath='{}'\ndefinition='{definition}'\nsettings=[{settings}]\n", engine.display()));
        }
        let printers = [
            ("a", "one", true),
            ("shared", "one", true),
            ("b", "same", true),
            ("c", "definition", false),
            ("d", "settings", false),
            ("e", "order", false),
        ];
        for (id, slicer, _) in printers {
            text.push_str(&format!(
                "[[printers]]\nid='{id}'\nname='P'\nmodel='M'\nslicer='{slicer}'\n"
            ));
        }
        let raw = crate::simulated::Simulated::new(
            crate::config::Config::from_text(&text, None).unwrap(),
            Arc::new(crate::simulated::SystemClock::default()),
        )
        .unwrap();
        // The app wraps this in Safety, as the service does.
        let app = super::super::coverage_tests::app_with(dir.path(), Arc::new(Prepared(raw)));
        app.saved.lock().await.insert(
            "ready".into(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let entry = Entry {
            id: "a".repeat(32),
            job: "ready".into(),
            target: "any".into(),
            profile: None,
            kind: None,
            reason: None,
            prepared: None,
            attempted: false,
            copy: None,
            file_model: None,
        };
        for (id, _, expected) in printers {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.id = id.into();
            assert_eq!(matches(&app, &entry, &printer).await, expected, "{id}");
        }
    }
}

#[cfg(test)]
mod forward_compatibility_tests {
    use super::*;

    #[test]
    fn saved_queue_ignores_unknown_fields_and_preserves_order() {
        let entries = serde_json::json!([
            {"id":"a".repeat(32),"job":"b".repeat(32),"target":"any",
             "profile":null,"kind":null,"reason":null,"prepared":null,
             "attempted":false,"future":{"version":2}},
            {"id":"c".repeat(32),"job":"d".repeat(32),"target":"removed",
             "profile":null,"kind":null,"reason":"Review again.","prepared":null,
             "attempted":true,"future":true}
        ]);
        let parsed = parse_queue(&serde_json::to_vec(&entries).unwrap()).unwrap();
        assert_eq!(parsed[0].id, "a".repeat(32));
        assert_eq!(parsed[1].id, "c".repeat(32));
        assert!(parsed[1].attempted);
        assert_eq!(parsed[1].reason.as_deref(), Some("Review again."));
    }
}

#[cfg(test)]
mod field_docs {
    use super::{Entry, Proposal};
    use crate::api_field_docs::assert_fields;

    #[test]
    fn entry_fields_are_documented() {
        assert_fields(
            &Entry {
                id: "entry".into(),
                job: "job".into(),
                target: "any".into(),
                profile: Some("fine".into()),
                kind: Some("simulated".into()),
                reason: Some("Check printer status.".into()),
                prepared: Some("prepared".into()),
                attempted: true,
                copy: Some(super::CopyOf {
                    number: 3,
                    of: 20,
                    batch: "batch".into(),
                    label: "bracket.3mf, 3 of 20".into(),
                }),
                file_model: Some("MINI".into()),
            },
            "### Queue entry fields",
        );
    }

    #[test]
    fn detail_fields_are_documented() {
        assert_fields(
            &super::Details {
                name: Some("bracket.3mf, 3 of 20".into()),
                estimate_seconds: Some(4200),
                bed_check: Some("workbench".into()),
                maybe_started: Some(true),
            },
            "### Queue details",
        );
    }

    #[test]
    fn proposal_fields_are_documented() {
        assert_fields(
            &Proposal {
                id: "entry".into(),
                printer: Some("workbench".into()),
                reason: Some("Check printer status.".into()),
            },
            "### Queue proposal fields",
        );
    }
}
