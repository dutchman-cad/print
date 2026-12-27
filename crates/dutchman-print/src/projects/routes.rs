//! Kept below server so preparation and queueing use the ordinary service paths.
use super::*;
use crate::projects::{
    manifest, segment,
    store::{self, Project, Run},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct FileRequest {
    file: PathBuf,
}
#[derive(Default, Deserialize)]
pub(super) struct QueueRequest {
    part: Option<usize>,
    count: Option<u32>,
    #[serde(default)]
    accept_hashes: HashMap<String, String>,
}
#[derive(Deserialize)]
pub(super) struct MarkRequest {
    printed: u32,
}
#[derive(Serialize)]
struct View {
    id: String,
    name: String,
    removed: bool,
    parts: Vec<PartView>,
}
#[derive(Default, Serialize)]
struct Counts {
    wanted: u32,
    printed: u32,
    printing: u32,
    queued: u32,
    failed: u32,
    missing: u32,
    unresolved: u32,
}
#[derive(Serialize)]
struct PartView {
    number: usize,
    #[serde(flatten)]
    part: manifest::Part,
    #[serde(flatten)]
    counts: Counts,
    accepted_hash: String,
    current_hash: Option<String>,
    file_problem: Option<String>,
    changed: bool,
    old_version_printed: u32,
    jobs: Vec<Value>,
}
fn conflict(message: impl Into<String>) -> Problem {
    (StatusCode::CONFLICT, message.into().into())
}
fn root(app: &App) -> &std::path::Path {
    &app.config.storage.data_dir
}
/// The one folder project files may come from. A request names files by their path on this
/// computer, so without a folder none is read.
fn folder(app: &App) -> Result<PathBuf, Problem> {
    app.config
        .projects_folder
        .clone()
        .ok_or_else(|| conflict("Projects have no folder yet. Set folder under [projects] in the config, put the project's files there, and restart the service."))
}
/// Refuses one project more than the limit. Removed projects are kept but not counted.
async fn room(app: &App) -> Result<(), Problem> {
    let ids = store::ids(root(app)).await.map_err(bad)?;
    let mut used = 0usize;
    if ids.len() >= store::MAX_PROJECTS {
        for id in &ids {
            // A damaged record counts: it may be a project in use.
            if !matches!(store::load(root(app), id).await, Ok(project) if project.removed) {
                used += 1;
            }
        }
    }
    if used >= store::MAX_PROJECTS {
        return Err(conflict(
            "There are already 100 projects. Remove one that is finished, then add this one.",
        ));
    }
    if ids.len() >= store::MAX_RECORDS {
        return Err(conflict("Too many saved projects. Move old records out of the projects folder in the data folder."));
    }
    Ok(())
}
/// The reasons a project file was not added, with their lines. Check gives the whole list.
fn problems(issues: &[manifest::Issue]) -> String {
    let mut text = "This project was not added.".to_owned();
    for issue in issues.iter().take(10) {
        text.push_str(&format!(" Line {}: {}", issue.line, issue.message));
    }
    if issues.len() > 10 {
        text.push_str(" Run project check to see the other problems.");
    }
    text
}
/// A printer whose presets can prepare a part for any printer. The queue may choose another.
async fn any_printer(app: &App) -> Result<String, Problem> {
    let fits = |id: &String| {
        app.backend.queue_profile(id).is_some() && app.backend.check_action(id, "start").is_ok()
    };
    let seen = app
        .backend
        .beds()
        .await
        .into_iter()
        .map(|(id, _)| id)
        .find(fits);
    if let Some(id) = seen {
        return Ok(id);
    }
    // The service just started and has not read its printers yet.
    let read = app.backend.printers().await.map_err(backend_error)?;
    read.into_iter()
        .map(|printer| printer.id)
        .find(fits)
        .ok_or_else(|| {
            conflict(
                "No configured printer can prepare this part. Configure a printer and try again.",
            )
        })
}
async fn lock() -> Result<tokio::sync::MutexGuard<'static, ()>, Problem> {
    tokio::time::timeout(Duration::from_secs(2), store::EDIT.lock())
        .await
        .map_err(|_| {
            conflict("Another project operation is in progress. Try again after it finishes.")
        })
}
pub(super) async fn check(
    State(app): State<Shared>,
    Json(input): Json<FileRequest>,
) -> Result<Json<manifest::Check>, Problem> {
    let folder = folder(&app)?;
    Ok(Json(
        store::work(move || Ok(manifest::check_inside(&folder, &input.file)))
            .await
            .map_err(bad)?,
    ))
}
pub(super) async fn add(
    State(app): State<Shared>,
    Json(input): Json<FileRequest>,
) -> Result<Response, Problem> {
    let folder = folder(&app)?;
    let files = folder.clone();
    let _edit = lock().await?;
    let checked = store::work(move || Ok(manifest::check_inside(&folder, &input.file)))
        .await
        .map_err(bad)?;
    if !checked.valid {
        return Err(bad(problems(&checked.issues)));
    }
    let spec = checked
        .project
        .ok_or_else(|| bad("Check the project file and try again."))?;
    store::folders(root(&app)).await.map_err(bad)?;
    room(&app).await?;
    let hashes = store::snapshot(files, &spec).await.map_err(bad)?;
    let project = Project {
        version: 1,
        id: crate::new_job_id().map_err(internal)?,
        corrections: vec![0; spec.parts.len()],
        spec,
        hashes,
        runs: Vec::new(),
        removed: false,
    };
    store::save(root(&app), &project).await.map_err(bad)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":project.id,"name":project.spec.name})),
    )
        .into_response())
}
pub(super) async fn list(State(app): State<Shared>) -> Result<Json<Vec<Value>>, Problem> {
    let _edit = lock().await?;
    let mut rows = Vec::new();
    for id in store::ids(root(&app)).await.map_err(bad)? {
        match store::load(root(&app), &id).await {
            Ok(mut p) if !p.removed => {
                match refresh(&app, &mut p).await {
                    Ok(states) => {
                        let parts: Vec<_> = (1..=p.spec.parts.len()).map(|number| json!({"number":number,"counts":counts(&p, number, &states)})).collect();
                        rows.push(json!({"id":id,"name":p.spec.name,"parts":parts}));
                    }
                    Err(_) => rows.push(json!({"id":id,"error":store::ERROR})),
                }
            }
            Ok(_) => {}
            Err(_) => rows.push(json!({"id":id,"error":store::ERROR})),
        }
    }
    Ok(Json(rows))
}
async fn refresh(app: &Shared, project: &mut Project) -> Result<HashMap<String, String>, Problem> {
    // No project lock is ever needed by printer controls. Bound the entire history/job read.
    // A project whose jobs have all ended needs neither, and nothing about it can change.
    if project.runs.iter().all(|run| run.outcome.is_some()) {
        return Ok(project
            .runs
            .iter()
            .filter_map(|run| Some((run.job.clone(), run.outcome.clone()?)))
            .collect());
    }
    let mut changed = false;
    let read = async {
        let history = crate::history::query(
            root(app),
            &crate::history::Filter {
                limit: Some(10000),
                ..Default::default()
            },
        )
        .await
        .map_err(backend_error)?;
        let mut records = HashMap::new();
        for record in history {
            if let Some(job) = record.job_id {
                records.entry(job).or_insert(record.outcome);
            }
        }
        let entries = app.queue.lock().await.clone();
        let mut states = HashMap::new();
        for run in &mut project.runs {
            if let Some(outcome) = &run.outcome {
                states.insert(run.job.clone(), outcome.clone());
                continue;
            }
            let bound = store::bound(root(app), &run.job).await.map_err(bad)?;
            let state = if let Some(outcome) = records.get(&bound) {
                outcome.clone()
            } else if let Some(entry) = entries.iter().find(|e| e.job == run.job) {
                if entry.attempted {
                    "unresolved".into()
                } else {
                    "queued".into()
                }
            } else {
                match app.backend.job(&bound).await {
                    Ok(job) => match job.state {
                        crate::backend::JobState::Done => "done",
                        crate::backend::JobState::Failed => "failed",
                        crate::backend::JobState::Cancelled => "cancelled",
                        crate::backend::JobState::Printing | crate::backend::JobState::Paused => {
                            "printing"
                        }
                        // A ready job outside the queue may still have an uncertain Start.
                        _ => "unresolved",
                    }
                    .into(),
                    Err(_) => "unresolved".into(),
                }
            };
            if matches!(
                state.as_str(),
                "done" | "failed" | "cancelled" | "stopped" | "ended" | "unresolved_after_restart"
            ) {
                run.outcome = Some(state.clone());
                changed = true;
            }
            states.insert(run.job.clone(), state);
        }
        Ok::<_, Problem>(states)
    };
    let states = tokio::time::timeout(Duration::from_secs(20), read).await.map_err(|_| conflict("Reading project progress took too long. Read job status and try again; never repeat an uncertain Start."))??;
    // Reading is frequent: every list and a check every 30 seconds. Write only news.
    if changed {
        store::save(root(app), project).await.map_err(bad)?;
    }
    Ok(states)
}
fn counts(project: &Project, part: usize, states: &HashMap<String, String>) -> Counts {
    let mut c = Counts {
        wanted: project
            .spec
            .parts
            .get(part.saturating_sub(1))
            .map_or(0, |p| p.count),
        ..Default::default()
    };
    for run in project.runs.iter().filter(|r| r.part == part) {
        match states
            .get(&run.job)
            .map(String::as_str)
            .or(run.outcome.as_deref())
        {
            Some("done") => c.printed += 1,
            Some("printing") => c.printing += 1,
            Some("queued") => c.queued += 1,
            Some("failed" | "cancelled" | "stopped") => c.failed += 1,
            _ => c.unresolved += 1,
        }
    }
    c.printed = u32::try_from(
        (i64::from(c.printed)
            + project
                .corrections
                .get(part.saturating_sub(1))
                .copied()
                .unwrap_or(0))
        .max(0),
    )
    .unwrap_or(u32::MAX);
    c.missing = c.wanted.saturating_sub(
        c.printed
            .saturating_add(c.printing)
            .saturating_add(c.queued)
            .saturating_add(c.unresolved),
    );
    c
}
async fn revisions(app: &App, project: &Project) -> Result<Vec<Result<String, String>>, Problem> {
    let folder = match folder(app) {
        Ok(folder) => folder,
        // The project can still be read and corrected; only its files can't.
        Err(_) => {
            let missing = "Projects have no folder yet. Set folder under [projects] in the config, put the project's files there, and restart the service.".to_owned();
            return Ok(vec![Err(missing); project.spec.parts.len()]);
        }
    };
    let parts = project.spec.parts.clone();
    store::work(move || {
        let mut cache = HashMap::new();
        let mut total = 0u64;
        let mut rows = Vec::new();
        for part in parts {
            let hash = cache.entry(part.file.clone()).or_insert_with(|| {
                let bytes = manifest::read_inside(&folder, &part.file, manifest::MAX_FILE)?;
                total = total.saturating_add(bytes.len() as u64);
                if total > 2 << 30 {
                    return Err(
                        "Project files exceed 2 GiB. Split this project into smaller projects."
                            .into(),
                    );
                }
                Ok(manifest::hash(&bytes))
            });
            rows.push(hash.clone());
        }
        Ok(rows)
    })
    .await
    .map_err(bad)
}
async fn view(
    app: &App,
    project: &Project,
    states: &HashMap<String, String>,
) -> Result<View, Problem> {
    let revisions = revisions(app, project).await?;
    let parts = project.spec.parts.iter().enumerate().map(|(index, part)| {
        let revision = revisions.get(index);
        let current = revision.and_then(|r| r.as_ref().ok()).cloned();
        let accepted = project.hashes.get(index).cloned().unwrap_or_default();
        let jobs: Vec<_> = project.runs.iter().filter(|r| r.part == index + 1).map(|r| json!({"job":r.job,"hash":r.hash,"state":states.get(&r.job).map(String::as_str).unwrap_or("unresolved")})).collect();
        let old = project.runs.iter().filter(|r| r.part == index + 1 && r.outcome.as_deref() == Some("done") && current.as_ref() != Some(&r.hash)).count();
        PartView { number: index + 1, part: part.clone(), counts: counts(project, index + 1, states), changed: current.as_ref() != Some(&accepted), accepted_hash: accepted, current_hash: current, file_problem: revision.and_then(|r| r.as_ref().err()).cloned(), old_version_printed: u32::try_from(old).unwrap_or(u32::MAX), jobs }
    }).collect();
    Ok(View {
        id: project.id.clone(),
        name: project.spec.name.clone(),
        removed: project.removed,
        parts,
    })
}
pub(super) async fn show(
    State(app): State<Shared>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    let _edit = lock().await?;
    let mut project = store::load(root(&app), &id).await.map_err(bad)?;
    let states = refresh(&app, &mut project).await?;
    Ok(Json(view(&app, &project, &states).await?).into_response())
}
pub(super) async fn mark(
    State(app): State<Shared>,
    Path((id, part)): Path<(String, usize)>,
    Json(input): Json<MarkRequest>,
) -> Result<Json<Value>, Problem> {
    let _edit = lock().await?;
    if input.printed > 10000000 {
        return Err(bad("Use a printed count from 0 to 10000000."));
    }
    let mut project = store::load(root(&app), &id).await.map_err(bad)?;
    if part == 0 || part > project.spec.parts.len() {
        return Err(bad("Choose a part number from project show."));
    }
    let _ = refresh(&app, &mut project).await?;
    let done = project
        .runs
        .iter()
        .filter(|r| r.part == part && r.outcome.as_deref() == Some("done"))
        .count();
    let correction = project
        .corrections
        .get_mut(part - 1)
        .ok_or_else(|| bad(store::ERROR))?;
    *correction = i64::from(input.printed) - i64::try_from(done).map_err(internal)?;
    store::save(root(&app), &project).await.map_err(bad)?;
    Ok(Json(json!({"id":id,"part":part,"printed":input.printed})))
}
pub(super) async fn remove(
    State(app): State<Shared>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let _edit = lock().await?;
    let mut project = store::load(root(&app), &id).await.map_err(bad)?;
    project.removed = true;
    store::save(root(&app), &project).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn queue(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Json(input): Json<QueueRequest>,
) -> Result<Json<Value>, Problem> {
    let _edit = lock().await?;
    let mut project = store::load(root(&app), &id).await.map_err(bad)?;
    if project.removed {
        return Err(conflict(
            "This project was removed. Add its manifest as a new project to queue more parts.",
        ));
    }
    if input
        .part
        .is_some_and(|n| n == 0 || n > project.spec.parts.len())
        || input.count.is_some_and(|n| n == 0 || n > 100)
        || input.count.is_some() && input.part.is_none()
    {
        return Err(bad(
            "Choose a valid part number; count needs one part and must be from 1 to 100.",
        ));
    }
    let states = refresh(&app, &mut project).await?;
    let folder = folder(&app)?;
    let revisions = revisions(&app, &project).await?;
    let selected: Vec<_> = (1..=project.spec.parts.len())
        .filter(|n| input.part.is_none_or(|p| p == *n))
        .collect();
    let mut plan = Vec::new();
    for part in selected {
        let missing = counts(&project, part, &states).missing;
        let count = input.count.unwrap_or(missing).min(missing);
        if count == 0 {
            continue;
        }
        let hash = revisions
            .get(part - 1)
            .ok_or_else(|| bad(store::ERROR))?
            .as_ref()
            .map_err(|e| conflict(format!("Part {part}: {e}")))?;
        if project.hashes.get(part - 1) != Some(hash) {
            if input.accept_hashes.get(&part.to_string()) != Some(hash) {
                return Err(conflict(format!("Part {part} changed. Read project show, review its old-version prints, then approve the current hash before queueing.")));
            }
            if let Some(accepted) = project.hashes.get_mut(part - 1) {
                *accepted = hash.clone();
            }
        }
        plan.push((part, count, hash.clone()));
    }
    let count: u32 = plan.iter().map(|(_, n, _)| *n).sum();
    if count > 100 || project.runs.len().saturating_add(count as usize) > store::MAX_RUNS {
        return Err(bad("Queue at most 100 copies per request and 5000 tracked jobs per project. Choose a part or a smaller count."));
    }
    store::save(root(&app), &project).await.map_err(bad)?;
    let mut added = Vec::new();
    for (number, count, hash) in plan {
        let part = project
            .spec
            .parts
            .get(number - 1)
            .ok_or_else(|| bad(store::ERROR))?
            .clone();
        // Resolve any through the existing queue profile matcher. Dispatch may choose another.
        let printer = if part.printer != "any" {
            part.printer.clone()
        } else {
            any_printer(&app).await?
        };
        for _ in 0..count {
            let (files_folder, path) = (folder.clone(), part.file.clone());
            let bytes = store::work(move || {
                manifest::read_inside(&files_folder, &path, manifest::MAX_FILE)
            })
            .await
            .map_err(bad)?;
            if manifest::hash(&bytes) != hash {
                return Err(conflict("The project file changed while queueing. Read project show and approve its current hash before continuing."));
            }
            let model = ModelKind::from_name(&part.file);
            let model =
                model.ok_or_else(|| bad("Choose a .3mf, .stl, .gcode, or .bgcode file."))?;
            let mut fields = vec![format!("printer={}", segment(&printer))];
            let options = serde_json::to_value(&part.options).map_err(internal)?;
            if let Some(options) = options.as_object() {
                for (key, value) in options {
                    if !value.is_null() {
                        let text = value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string());
                        fields.push(format!("{key}={}", segment(&text)));
                    }
                }
            }
            let request = Request::post(format!("/api/v1/jobs?{}", fields.join("&")))
                .header(header::CONTENT_TYPE, model.content_type())
                .body(axum::body::Body::from(bytes))
                .map_err(internal)?;
            let job = create_job(&app, request).await?;
            app.backend
                .project_review(
                    &job.id,
                    serde_json::to_value(crate::projects::start::Review {
                        data: root(&app).to_path_buf(),
                        original: job.id.clone(),
                        folder: folder.clone(),
                        file: part.file.clone(),
                        hash: hash.clone(),
                    })
                    .map_err(internal)?,
                )
                .await
                .map_err(backend_error)?;
            // Save the reservation before exposing the job to dispatch. A lost response can
            // leave an unresolved reservation, but can never queue an untracked duplicate.
            store::reserve(root(&app), &job.id).await.map_err(bad)?;
            project.runs.push(Run {
                part: number,
                job: job.id.clone(),
                hash: hash.clone(),
                outcome: None,
            });
            store::save(root(&app), &project).await.map_err(bad)?;
            let input = serde_json::from_value(json!({"job":job.id,"target":part.printer}))
                .map_err(internal)?;
            let response = super::queue::add(State(app.clone()), Json(input)).await?;
            let bytes = axum::body::to_bytes(response.into_body(), 16384)
                .await
                .map_err(internal)?;
            let entry: Value = serde_json::from_slice(&bytes).map_err(internal)?;
            added.push(entry);
        }
    }
    Ok(Json(json!({"id":id,"queued":added})))
}

/// Reconcile periodically so completed counts outlive the bounded history log. This worker
/// is independent of initialization, printer command locks, and Stop/Cancel paths.
pub(super) fn watch(app: &Shared) {
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let Some(app) = weak.upgrade() else {
                return;
            };
            let Ok(_edit) = store::EDIT.try_lock() else {
                continue;
            };
            let Ok(ids) = store::ids(root(&app)).await else {
                continue;
            };
            for id in ids {
                if let Ok(mut project) = store::load(root(&app), &id).await {
                    let _ = refresh(&app, &mut project).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    #[tokio::test]
    async fn stop_works_while_a_project_operation_holds_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let config = toml::from_str("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\nexternal_job='Outside print'\n").unwrap();
        let mut settings = ServerConfig::default();
        settings.storage.data_dir = dir.path().into();
        settings.storage.min_free = 0;
        let backend = crate::simulated::Simulated::new(config, settings.clock.clone()).unwrap();
        let app = crate::router(Arc::new(backend), settings);
        // A stalled project read owns this lock. Stop must not consult it.
        let _held = store::EDIT.lock().await;
        let request = Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":"stop","printer":"demo"}).to_string(),
            ))
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(2), app.clone().oneshot(request))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let challenge: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let request = Request::post("/api/v1/printers/demo/stop")
            .header("content-type", "application/json")
            .header("Plugin-Confirmation", "a".repeat(64))
            .body(Body::from(
                json!({"confirmation":challenge["id"]}).to_string(),
            ))
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(2), app.oneshot(request))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn project_response_fields_are_documented() {
        let counts = Counts::default();
        let part = PartView {
            number: 1,
            part: manifest::Part {
                file: "part.3mf".into(),
                count: 1,
                material: "PLA".into(),
                printer: "any".into(),
                options: Options::default(),
                note: String::new(),
                line: 1,
            },
            counts,
            accepted_hash: "a".repeat(64),
            current_hash: Some("a".repeat(64)),
            file_problem: None,
            changed: false,
            old_version_printed: 0,
            jobs: Vec::new(),
        };
        crate::api_field_docs::assert_fields(&part, "### Project part fields");
        let view = View {
            id: "a".repeat(32),
            name: "Assembly".into(),
            removed: false,
            parts: vec![part],
        };
        crate::api_field_docs::assert_fields(&view, "### Project fields");
    }
}
