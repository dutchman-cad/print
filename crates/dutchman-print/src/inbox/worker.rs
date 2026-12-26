//! Server integration. The filesystem thread owns no service locks or backend handle.
use super::*;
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
}
#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    records: Vec<Record>,
}
impl Ledger {
    async fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = match crate::safety::read_state(path).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(ledger_error()),
        };
        if bytes.len() > 2 << 20 {
            return Err(ledger_error());
        }
        let ledger: Self = serde_json::from_slice(&bytes).map_err(|_| ledger_error())?;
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
    for (index, folder) in app
        .config
        .folders
        .iter()
        .take(crate::inbox::MAX_FOLDERS)
        .cloned()
        .enumerate()
    {
        let weak = Arc::downgrade(app);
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
            loop {
                let Some(app) = weak.upgrade() else { break };
                let key = crate::safety::hash(folder.path.to_string_lossy().as_bytes());
                let state = app
                    .config
                    .storage
                    .data_dir
                    .join(format!("inbox-{key}.json"));
                let outcome = look(
                    &app,
                    &folder,
                    &worker,
                    &state,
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
    state: &std::path::Path,
    ledger: &mut Option<Ledger>,
    previous: &mut BTreeMap<String, io::Stamp>,
    report: &mut Report,
) -> Result<(), String> {
    let path = folder.path.clone();
    let data = app.config.storage.data_dir.clone();
    let files = worker.run(move || io::scan(&path, &data)).await?;
    report.last_look = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    );
    if ledger.is_none() {
        *ledger = Some(Ledger::load(state).await?);
    }
    let ledger = ledger.as_mut().ok_or_else(ledger_error)?;
    // A complete listing proves that a previous export is gone. A new copy after this
    // point is intentional. A failed or capped listing never discards a receipt.
    let mut changed = false;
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
    if changed || ledger.records.len() != count {
        ledger.save(state).await?;
    }
    let mut problem = None;
    report.waiting.clear();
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
        let path = folder.path.clone();
        let reading = file.clone();
        let limit = app.config.storage.max_upload.min(200 << 20);
        let (bytes, hash) = match worker
            .run(move || {
                let bytes = io::read(&path, &reading, limit)?;
                let hash = crate::safety::hash(&bytes);
                Ok((bytes, hash))
            })
            .await
        {
            Ok(read) => read,
            Err(error) if error == io::SLOW => return Err(error),
            Err(error) if error == io::CHANGED => {
                report.waiting.push(file.name.clone());
                continue;
            }
            Err(error) => {
                refuse(ledger, state, worker, folder, file, String::new(), error).await?;
                continue;
            }
        };
        if let Some(record) = ledger
            .records
            .iter()
            .find(|r| r.name == file.name && r.hash == hash && r.queued && !r.moved)
        {
            if folder.done == Done::Move {
                let path = folder.path.clone();
                let moving = file.clone();
                let moving_hash = record.hash.clone();
                match worker
                    .run(move || io::move_queued(&path, &moving, &moving_hash, limit))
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
        let pending = ledger
            .records
            .iter()
            .find(|r| {
                r.name == file.name && r.hash == hash && r.reason.is_none() && !r.moved && !r.queued
            })
            .and_then(|r| r.job.clone());
        let recovering = pending.is_some();
        let job = match pending {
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
                    });
                    ledger.save(state).await?; // Write-ahead receipt, before the queue transaction.
                    job
                }
                Err(error) => {
                    refuse(ledger, state, worker, folder, file, hash, error).await?;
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
            if let Err(error) = queue::add(State(app.clone()), Json(input)).await {
                if error.0 == StatusCode::INTERNAL_SERVER_ERROR {
                    return Err(ledger_error());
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
            let moving_hash = hash.clone();
            match worker
                .run(move || io::move_queued(&path, &moving, &moving_hash, limit))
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
    });
    ledger.save(state).await?;
    log_line!("Watched folder: a file was not queued. {reason}");
    let path = folder.path.clone();
    let name = file.name.clone();
    worker.run(move || io::refuse(&path, &name, &reason)).await
}
async fn prepare(
    app: &Shared,
    folder: &Folder,
    name: &str,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let model = ModelKind::from_name(std::path::Path::new(name))
        .ok_or("This file kind is not supported yet. Choose a file accepted by queue add.")?;
    let printer = if folder.printer == "any" {
        app.backend
            .printers()
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|p| app.backend.queue_profile(&p.id).is_some())
            .map(|p| p.id)
            .ok_or("No preparation printer is available. Configure a printer for this folder.")?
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
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/jobs?{query}"))
        .header(header::CONTENT_TYPE, model.content_type())
        .body(axum::body::Body::from(bytes))
        .map_err(|_| ledger_error())?;
    create_job(app, request)
        .await
        .map(|j| j.id)
        .map_err(|p| p.1.message)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
