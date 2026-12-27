//! Server integration. The filesystem thread owns no service locks or backend handle.
use super::*;
use crate::inbox::pending::Pending;
use crate::inbox::{io, Done, Folder, Refusal, Report, MAX_RECORDS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    name: String,
    hash: String,
    stamp: io::Stamp,
    job: Option<String>,
    queued: bool,
    #[serde(default)]
    moved: bool,
    reason: Option<String>,
    #[serde(default)]
    retry_queue: bool,
    #[serde(default)]
    identity: Option<(u64, u64)>,
}
#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    records: Vec<Record>,
    /// The folder itself. An unmounted drive leaves another, empty folder at the same path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<(u64, u64)>,
}
impl Ledger {
    async fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = match crate::safety::read_state(path).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(ledger_error()),
        };
        Self::decode(&bytes)
    }
    async fn load_with_legacy(
        path: &std::path::Path,
        legacy: &std::path::Path,
    ) -> Result<Self, String> {
        match crate::safety::read_state(path).await {
            Ok(bytes) => Self::decode(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::load(legacy).await,
            Err(_) => Err(ledger_error()),
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 2 << 20 {
            return Err(ledger_error());
        }
        let ledger: Self = serde_json::from_slice(bytes).map_err(|_| ledger_error())?;
        if ledger.records.len() > MAX_RECORDS
            || ledger.records.iter().any(|r| {
                !io::allowed(&r.name)
                    || (!r.hash.is_empty() && r.hash.len() != 64)
                    || r.reason.as_ref().is_some_and(|r| r.len() > 1024)
                    || r.job
                        .as_ref()
                        .is_some_and(|id| crate::validate_job_id(id).is_err())
            })
        {
            return Err(ledger_error());
        }
        Ok(ledger)
    }
    async fn save(&self, path: &std::path::Path) -> Result<(), String> {
        if self.records.len() > MAX_RECORDS {
            return Err(ledger_error());
        }
        let bytes = serde_json::to_vec(self).map_err(|_| ledger_error())?;
        if bytes.len() > 2 << 20 {
            return Err(ledger_error());
        }
        crate::safety::write_state(path, &bytes)
            .await
            .map_err(|_| ledger_error())
    }
}
fn ledger_error() -> String {
    "Cannot read or save the watched folder record. Check inbox state in the private data folder and restore a valid backup before importing again.".into()
}
pub(super) async fn list(State(app): State<Shared>) -> Json<Vec<Report>> {
    Json(app.inbox.lock().await.clone())
}
async fn publish(app: &App, index: usize, report: &Report) {
    if let Some(row) = app.inbox.lock().await.get_mut(index) {
        *row = report.clone();
    }
}
fn message(report: &mut Report, next: Option<String>) {
    if report.message != next {
        log_line!(
            "Watched folder {}: {}",
            report.folder,
            next.as_deref().unwrap_or("The folder is available again.")
        );
        report.message = next;
    }
}
pub(super) fn spawn(app: &Shared) {
    let claims = Arc::new(std::sync::Mutex::new(BTreeMap::new()));
    for (index, folder) in app
        .config
        .folders
        .iter()
        .take(crate::inbox::MAX_FOLDERS)
        .cloned()
        .enumerate()
    {
        let weak = Arc::downgrade(app);
        let claims = claims.clone();
        tokio::spawn(async move {
            let mut report = Report {
                folder: index + 1,
                name: folder
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                ..Default::default()
            };
            let worker = match io::Worker::new() {
                Ok(worker) => worker,
                Err(error) => {
                    message(&mut report, Some(error));
                    if let Some(app) = weak.upgrade() {
                        publish(&app, index, &report).await;
                    }
                    return;
                }
            };
            let mut previous = BTreeMap::new();
            let mut ledger = None;
            let mut pending = Pending {
                claims: Some((claims, index)),
                ..Default::default()
            };
            loop {
                let Some(app) = weak.upgrade() else { break };
                let outcome = look(
                    &app,
                    &folder,
                    &worker,
                    &mut pending,
                    &mut ledger,
                    &mut previous,
                    &mut report,
                )
                .await;
                message(&mut report, outcome.err());
                publish(&app, index, &report).await;
                drop(app);
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    }
}
#[allow(clippy::too_many_arguments)]
async fn look(
    app: &Shared,
    folder: &Folder,
    worker: &io::Worker,
    pending: &mut Pending,
    ledger: &mut Option<Ledger>,
    previous: &mut BTreeMap<String, io::Stamp>,
    report: &mut Report,
) -> Result<(), String> {
    if pending.resolved.is_none() {
        let path = folder.path.clone();
        let data = app.config.storage.data_dir.clone();
        pending.resolved = Some(worker.run(move || io::resolve(&path, &data)).await?);
    }
    let legacy_state = state_path(&app.config.storage.data_dir, &folder.path);
    let mut folder = folder.clone();
    folder.path = pending.resolved.clone().ok_or_else(ledger_error)?;
    let folder = &folder;
    pending.claim(&folder.path)?;
    let path = folder.path.clone();
    let data = app.config.storage.data_dir.clone();
    let (files, identity) = match worker
        .run(move || Ok((io::scan(&path, &data)?, io::folder_identity(&path)?)))
        .await
    {
        Ok(listing) => listing,
        Err(error) => {
            pending.resolved = None;
            return Err(error);
        }
    };
    let state = state_path(&app.config.storage.data_dir, &folder.path);
    if pending.state.as_ref() != Some(&state) {
        *ledger = None;
        previous.clear();
        pending.cancel_reads();
        pending.state = Some(state.clone());
    }
    let state = state.as_path();
    pending.retain(&files);
    report.last_look = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    );
    if ledger.is_none() {
        let loaded = Ledger::load_with_legacy(state, &legacy_state).await?;
        // Persist a legacy receipt under the resolved name before any queue action.
        // This preserves imports made before path resolution was introduced.
        if legacy_state != state && !loaded.records.is_empty() {
            loaded.save(state).await?;
        }
        *ledger = Some(loaded);
    }
    let ledger = ledger.as_mut().ok_or_else(ledger_error)?;
    // A complete listing proves that a previous export is gone. A new copy after this
    // point is intentional. A failed or capped listing never discards a receipt, nor does
    // one of another folder: when a drive is not mounted, its empty mount point must not
    // make every kept export count as new once the drive is back.
    let mut changed = false;
    if ledger.folder.is_none_or(|known| known == identity) {
        for record in &mut ledger.records {
            if record.queued && !record.moved && !files.iter().any(|f| f.name == record.name) {
                record.moved = true;
                changed = true;
            }
        }
        let count = ledger.records.len();
        ledger
            .records
            .retain(|r| r.queued || files.iter().any(|f| f.name == r.name));
        changed |= ledger.records.len() != count;
    }
    if ledger.folder != Some(identity) && !files.is_empty() {
        ledger.folder = Some(identity);
        changed = true;
    }
    if changed {
        ledger.save(state).await?;
    }
    let mut problem = None;
    report.waiting.clear();
    report.waiting_reasons.clear();
    for file in &files {
        let settled = previous.get(&file.name) == Some(&file.stamp);
        if !settled {
            report.waiting.push(file.name.clone());
            continue;
        }
        if ledger
            .records
            .iter()
            .any(|r| r.name == file.name && r.stamp == file.stamp && r.reason.is_some())
        {
            continue;
        }
        if folder.done == Done::Keep
            && ledger
                .records
                .iter()
                .any(|r| r.name == file.name && r.stamp == file.stamp && r.queued && !r.moved)
        {
            continue;
        }
        if let Some(reason) = pending.waiting(file) {
            if ledger
                .records
                .iter()
                .any(|r| r.name == file.name && r.queued && !r.moved)
            {
                problem = Some(reason.clone());
            }
            waiting(report, file, reason);
            continue;
        }
        if let Some(original) = ledger
            .records
            .iter()
            .find(|r| r.name == file.name && r.stamp == file.stamp && r.queued && !r.moved)
            .and_then(|r| r.identity)
        {
            let path = folder.path.clone();
            let moving = file.clone();
            match worker
                .run(move || io::move_queued(&path, &moving, original))
                .await
            {
                Ok(()) => {
                    if let Some(record) = ledger.records.iter_mut().find(|r| {
                        r.name == file.name && r.stamp == file.stamp && r.queued && !r.moved
                    }) {
                        record.moved = true;
                    }
                    ledger.save(state).await?;
                    pending.clear(&file.name);
                }
                Err(_) => {
                    let reason = move_error();
                    pending.retry(file, reason.clone());
                    problem = Some(reason);
                }
            }
            continue;
        }
        let limit = app.config.storage.max_upload.min(200 << 20);
        let read = match pending.read(folder.path.clone(), file, limit) {
            None => {
                waiting(report, file, pending.read_reason(&file.name));
                continue;
            }
            Some(Ok(read)) => read,
            Some(Err(io::ReadError::Temporary(reason))) => {
                pending.retry(file, reason.clone());
                waiting(report, file, reason);
                continue;
            }
            Some(Err(io::ReadError::Permanent(reason))) => {
                refuse(ledger, state, worker, folder, file, String::new(), reason).await?;
                continue;
            }
        };
        let io::ReadFile {
            bytes,
            hash,
            identity,
        } = read;
        if let Some(record) = ledger
            .records
            .iter_mut()
            .find(|r| r.name == file.name && r.hash == hash && r.queued && !r.moved)
        {
            // Same contents with a new date: remember it, or every look reads it again.
            record.stamp = file.stamp.clone();
            record.identity = Some(identity);
            ledger.save(state).await?;
            if folder.done == Done::Move {
                let path = folder.path.clone();
                let moving = file.clone();
                match worker
                    .run(move || io::move_queued(&path, &moving, identity))
                    .await
                {
                    Ok(()) => {
                        if let Some(record) = ledger
                            .records
                            .iter_mut()
                            .find(|r| r.name == file.name && r.hash == hash && !r.moved)
                        {
                            record.moved = true;
                        }
                        ledger.save(state).await?;
                    }
                    Err(_) => problem = Some(move_error()),
                }
            }
            continue;
        }
        if ledger.records.len() >= MAX_RECORDS {
            if let Some(index) = ledger.records.iter().position(|r| r.moved) {
                ledger.records.remove(index);
            }
        }
        if ledger.records.len() >= MAX_RECORDS {
            return Err("The watched folder record is full. Remove old exports from the folder before adding more.".into());
        }
        initialize(app).await.map_err(|_| {
            "Cannot load saved jobs. Check the private data folder before importing again."
        })?;
        let prepared = ledger
            .records
            .iter()
            .find(|r| {
                r.name == file.name && r.hash == hash && r.reason.is_none() && !r.moved && !r.queued
            })
            .and_then(|r| r.job.clone());
        let recovering = prepared.as_ref().is_some_and(|job| {
            !ledger
                .records
                .iter()
                .any(|r| r.job.as_ref() == Some(job) && r.retry_queue)
        });
        let job = match prepared {
            Some(job) => job,
            None => match prepare(app, folder, &file.name, bytes).await {
                Ok(job) => {
                    ledger.records.retain(|r| r.name != file.name || r.queued);
                    ledger.records.push(Record {
                        name: file.name.clone(),
                        hash: hash.clone(),
                        stamp: file.stamp.clone(),
                        job: Some(job.clone()),
                        queued: false,
                        moved: false,
                        reason: None,
                        retry_queue: true,
                        identity: Some(identity),
                    });
                    // No queue request has happened: a disk failure here can safely retry.
                    if let Err(reason) = ledger.save(state).await {
                        pending.retry(file, reason.clone());
                        waiting(report, file, reason);
                        continue;
                    }
                    job
                }
                Err(error) => {
                    if error.temporary {
                        pending.retry(file, error.reason.clone());
                        waiting(report, file, error.reason);
                    } else {
                        refuse(ledger, state, worker, folder, file, hash, error.reason).await?;
                    }
                    continue;
                }
            },
        };
        let already = app.queue.lock().await.iter().any(|e| e.job == job);
        if !already
            && queue::load(app)
                .await
                .map_err(|_| ledger_error())?
                .iter()
                .any(|e| e.job == job)
        {
            return Err("A folder job was saved, but its result was not received. Restart the service to reload the queue before importing more files.".into());
        }
        if recovering && !already {
            refuse(ledger, state, worker, folder, file, hash,
                "An earlier import ended before its queue result was recorded. Check the queue. To request this part again, remove the export, let the folder notice, then save a new copy.".into()).await?;
            continue;
        }
        let input = serde_json::from_value(
            serde_json::json!({"job":job,"target":folder.printer,"copies":folder.copies}),
        )
        .map_err(|_| ledger_error())?;
        if !already {
            if let Some(record) = ledger
                .records
                .iter_mut()
                .find(|r| r.job.as_ref() == Some(&job))
            {
                record.retry_queue = false;
            }
            if let Err(reason) = ledger.save(state).await {
                if let Some(record) = ledger
                    .records
                    .iter_mut()
                    .find(|r| r.job.as_ref() == Some(&job))
                {
                    record.retry_queue = true;
                }
                pending.retry(file, reason.clone());
                waiting(report, file, reason);
                continue;
            }
            if let Err(error) = queue::add(State(app.clone()), Json(input)).await {
                if error.0 == StatusCode::INTERNAL_SERVER_ERROR {
                    // A failed save may have committed. Retry only after a complete
                    // disk read proves that this job was not added. Otherwise keep
                    // the uncertain receipt for reconciliation after restart.
                    let saved = queue::load(app).await.map_err(|_| ledger_error())?;
                    if saved.iter().any(|entry| entry.job == job) {
                        return Err("A folder job was saved, but its result was not received. Restart the service to reload the queue before importing more files.".into());
                    }
                }
                if temporary_status(error.0) {
                    if let Some(record) = ledger
                        .records
                        .iter_mut()
                        .find(|r| r.job.as_ref() == Some(&job))
                    {
                        record.retry_queue = true;
                    }
                    // The no-add result is known in this process even if a full
                    // disk prevents saving the retry marker. A restart remains
                    // conservative if it finds the earlier uncertain receipt.
                    let _ = ledger.save(state).await;
                    pending.retry(file, error.1.message.clone());
                    waiting(report, file, error.1.message);
                    continue;
                }
                refuse(ledger, state, worker, folder, file, hash, error.1.message).await?;
                continue;
            }
        }
        if let Some(record) = ledger
            .records
            .iter_mut()
            .find(|r| r.job.as_ref() == Some(&job))
        {
            record.queued = true;
        }
        ledger.save(state).await?; // Even a crash before moving cannot cause a second add.
        let path = folder.path.clone();
        let name = file.name.clone();
        if worker
            .run(move || io::clear_refusal(&path, &name))
            .await
            .is_err()
        {
            problem = Some("The file is queued, but its old refusal note could not be removed. Check the folder permissions and remove the old note.".into());
        }
        log_line!(
            "Watched folder {}: a file was queued and is waiting for a bed check and Start.",
            report.folder
        );
        if folder.done == Done::Move {
            let path = folder.path.clone();
            let moving = file.clone();
            match worker
                .run(move || io::move_queued(&path, &moving, identity))
                .await
            {
                Ok(()) => {
                    if let Some(record) = ledger
                        .records
                        .iter_mut()
                        .find(|r| r.job.as_ref() == Some(&job))
                    {
                        record.moved = true;
                    }
                    ledger.save(state).await?;
                }
                Err(_) => problem = Some(move_error()),
            }
        }
        pending.clear(&file.name);
        report.queued.push(file.name.clone());
        if report.queued.len() > MAX_RECORDS {
            report.queued.remove(0);
        }
    }
    *previous = files.into_iter().map(|f| (f.name, f.stamp)).collect();
    report.refused = ledger
        .records
        .iter()
        .filter_map(|r| {
            Some(Refusal {
                name: r.name.clone(),
                reason: r.reason.clone()?,
            })
        })
        .collect();
    for record in ledger.records.iter().filter(|r| r.queued) {
        if !report.queued.contains(&record.name) {
            report.queued.push(record.name.clone());
        }
    }
    problem.map_or(Ok(()), Err)
}
fn state_path(data: &std::path::Path, resolved: &std::path::Path) -> std::path::PathBuf {
    let key = crate::safety::hash(resolved.to_string_lossy().as_bytes());
    data.join(format!("inbox-{key}.json"))
}
fn waiting(report: &mut Report, file: &io::Seen, reason: String) {
    report.waiting.push(file.name.clone());
    report.waiting_reasons.push(Refusal {
        name: file.name.clone(),
        reason,
    });
}
struct ImportError {
    temporary: bool,
    reason: String,
}
impl ImportError {
    fn temporary(reason: impl Into<String>) -> Self {
        Self {
            temporary: true,
            reason: reason.into(),
        }
    }
    fn permanent(reason: impl Into<String>) -> Self {
        Self {
            temporary: false,
            reason: reason.into(),
        }
    }
}
fn temporary_status(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
}
fn move_error() -> String {
    "The file is queued, but cannot be moved. Check the queued subfolder permissions; it will not be added twice.".into()
}
#[allow(clippy::too_many_arguments)]
async fn refuse(
    ledger: &mut Ledger,
    state: &std::path::Path,
    worker: &io::Worker,
    folder: &Folder,
    file: &io::Seen,
    hash: String,
    reason: String,
) -> Result<(), String> {
    let reason: String = reason.chars().take(256).collect();
    ledger.records.retain(|r| r.name != file.name || r.queued);
    if ledger.records.len() >= MAX_RECORDS {
        return Err(ledger_error());
    }
    ledger.records.push(Record {
        name: file.name.clone(),
        hash,
        stamp: file.stamp.clone(),
        job: None,
        queued: false,
        moved: false,
        reason: Some(reason.clone()),
        retry_queue: false,
        identity: None,
    });
    ledger.save(state).await?;
    log_line!("Watched folder: a file was not queued. {reason}");
    let path = folder.path.clone();
    let name = file.name.clone();
    worker.run(move || io::refuse(&path, &name, &reason)).await
}
/// Carries the typed preparation outcome through the internal upload route. A slicer
/// rejection can otherwise look like the same HTTP 500 as an upload disk failure.
#[derive(Clone, Default)]
pub(super) struct Preparation(Arc<std::sync::atomic::AtomicBool>);
impl Preparation {
    pub(super) fn failed(&self, error: &Error) {
        if matches!(error, Error::Failed(_)) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
async fn prepare(
    app: &Shared,
    folder: &Folder,
    name: &str,
    bytes: Vec<u8>,
) -> Result<String, ImportError> {
    let model = ModelKind::from_name(std::path::Path::new(name)).ok_or_else(|| {
        ImportError::permanent(
            "This file kind is not supported yet. Choose a file accepted by queue add.",
        )
    })?;
    let printer = if folder.printer == "any" {
        tokio::time::timeout(Duration::from_secs(4), app.backend.printers())
            .await
            .map_err(|_| ImportError::temporary("Cannot list preparation printers. Check the service; this file will be tried again."))?
            .map_err(|_| ImportError::temporary("Cannot list preparation printers. Check the service; this file will be tried again."))?
            .into_iter()
            .find(|p| app.backend.queue_profile(&p.id).is_some())
            .map(|p| p.id)
            .ok_or_else(|| ImportError::temporary("No preparation printer is available. Configure a printer for this folder; this file will be tried again."))?
    } else {
        folder.printer.clone()
    };
    let mut fields = vec![("printer", printer), ("name", name.to_owned())];
    for (key, value) in [
        ("printer_profile", &folder.printer_profile),
        ("print_profile", &folder.print_profile),
        ("filament_profile", &folder.filament_profile),
    ] {
        if let Some(value) = value {
            fields.push((key, value.clone()));
        }
    }
    let query = fields
        .into_iter()
        .map(|(key, value)| {
            format!(
                "{key}={}",
                value
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    let marker = Preparation::default();
    let request = Request::builder()
        .extension(marker.clone())
        .method(Method::POST)
        .uri(format!("/api/v1/jobs?{query}"))
        .header(header::CONTENT_TYPE, model.content_type())
        .body(axum::body::Body::from(bytes))
        .map_err(|_| ImportError::temporary(ledger_error()))?;
    create_job(app, request)
        .await
        .map(|j| j.id)
        .map_err(|p| ImportError {
            temporary: !marker.0.load(std::sync::atomic::Ordering::SeqCst) && temporary_status(p.0),
            reason: p.1.message,
        })
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
