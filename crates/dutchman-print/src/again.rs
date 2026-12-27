//! Repeat is preparation only; ordinary job and queue confirmations still own every Start.
use super::*;
use axum::body::Body;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Repeat {
    printer: Option<String>,
    copies: Option<usize>,
    queue: bool,
}
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
pub(super) async fn prepare(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Json(input): Json<Repeat>,
) -> Result<Response, Problem> {
    crate::validate_job_id(&id).map_err(bad)?;
    let copies = input.copies.unwrap_or(1);
    if !(1..=100).contains(&copies) {
        return Err(bad("Choose 1 to 100 copies."));
    }
    if !input.queue && copies != 1 {
        return Err(bad("Use --queue to prepare several copies."));
    }
    let store = app
        .backend
        .kept_files()
        .ok_or_else(|| backend_error(Error::Refused(crate::kept_files::NOT_KEPT.into())))?;
    let records = crate::history::journal(&app.config.storage.data_dir)
        .await
        .map_err(backend_error)?;
    if !records.iter().any(|r| r.job_id.as_deref() == Some(&id)) {
        return Err(backend_error(Error::NotFound));
    }
    if app.saved.lock().await.len() >= 5000 {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many saved jobs. Wait for jobs to expire.".into(),
        ));
    }
    let _upload = app.uploads.try_acquire().map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server is receiving too many uploads. Try again later.".into(),
        )
    })?;
    let storage = app.config.storage.clone();
    tokio::task::spawn_blocking(move || {
        hardening::check_storage(&storage.data_dir, storage.max_data, storage.min_free)
    })
    .await
    .map_err(internal)?
    .map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server has too little storage for a new job. Try again after saved jobs expire."
                .into(),
        )
    })?;
    let new_id = crate::new_job_id().map_err(internal)?;
    let dir = crate::job_dir(&app.config.storage.data_dir, &new_id).map_err(internal)?;
    let folder = job_folders::Unfinished::new(app.clone(), &new_id, &dir);
    folder.make().await.map_err(internal)?;
    let (recipe, path, note) = store
        .materialize(id, input.printer, dir.clone())
        .await
        .map_err(backend_error)?;
    let bytes = crate::safety::file_bytes(&path)
        .await
        .map_err(backend_error)?;
    let model = ModelKind::from_name(&path)
        .ok_or_else(|| bad("Choose a .3mf, .stl, .gcode, or .bgcode file."))?;
    let mut fields = vec![("printer", recipe.printer.clone())];
    for (key, value) in [
        ("printer_profile", recipe.options.printer_profile),
        ("print_profile", recipe.options.print_profile),
        ("filament_profile", recipe.options.filament_profile),
        ("name", recipe.options.name),
        ("slot_map", recipe.options.slot_map),
    ] {
        if let Some(value) = value {
            fields.push((key, value));
        }
    }
    if let Some(plate) = recipe.options.plate {
        fields.push(("plate", plate.to_string()));
    }
    let query = fields
        .into_iter()
        .map(|(k, v)| format!("{k}={}", encode(&v)))
        .collect::<Vec<_>>()
        .join("&");
    let request = Request::builder()
        .uri(format!("/api/v1/jobs?{query}"))
        .header(header::CONTENT_TYPE, model.content_type())
        .body(Body::from(bytes))
        .map_err(internal)?;
    create_in(&app, &new_id, &dir, request, &folder).await?;
    app.backend.repeat_note(&new_id, note).await;
    checkpoint(&app).await?;
    let job = app.backend.job(&new_id).await.map_err(backend_error)?;
    if input.queue {
        let copies = input.copies.or(job.estimate.parts).unwrap_or(1);
        let add = serde_json::from_value(
            serde_json::json!({"job": new_id, "target": recipe.printer, "copies": copies}),
        )
        .map_err(internal)?;
        return queue::add(State(app.clone()), Json(add)).await;
    }
    Ok((StatusCode::CREATED, Json(job)).into_response())
}
