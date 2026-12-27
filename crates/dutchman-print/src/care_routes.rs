//! Metadata-only routes under the ordinary authenticated, same-origin API guard.
use super::*;
use crate::care;
#[derive(Default, serde::Deserialize)]
pub(super) struct Filter {
    #[serde(default)]
    due: bool,
}
#[derive(serde::Deserialize)]
pub(super) struct PrinterFilter {
    printer: String,
}
#[derive(serde::Deserialize)]
pub(super) struct Done {
    note: Option<String>,
}
pub(super) async fn list(
    State(app): State<Shared>,
    Query(filter): Query<Filter>,
) -> Result<Json<care::List>, Problem> {
    care::list(&app.config.storage.data_dir, filter.due)
        .await
        .map(Json)
        .map_err(backend_error)
}
pub(super) async fn add(
    State(app): State<Shared>,
    request: Request,
) -> Result<impl IntoResponse, Problem> {
    let request: care::Add = body(request).await?;
    // Validate membership without a status read or any printer connection.
    configured(&app, &request.printer)?;
    let task = care::add(&app.config.storage.data_dir, request)
        .await
        .map_err(backend_error)?;
    Ok((StatusCode::CREATED, Json(task)))
}
pub(super) async fn done(
    State(app): State<Shared>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Json<care::Task>, Problem> {
    let request: Done = body(request).await?;
    care::done(&app.config.storage.data_dir, &id, request.note)
        .await
        .map(Json)
        .map_err(backend_error)
}
pub(super) async fn remove(
    State(app): State<Shared>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    care::remove(&app.config.storage.data_dir, &id)
        .await
        .map_err(backend_error)?;
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn log(
    State(app): State<Shared>,
    Query(filter): Query<PrinterFilter>,
) -> Result<Json<Vec<care::Completion>>, Problem> {
    configured(&app, &filter.printer)?;
    care::log(&app.config.storage.data_dir, &filter.printer)
        .await
        .map(Json)
        .map_err(backend_error)
}
pub(super) async fn suggest(
    State(app): State<Shared>,
    Query(filter): Query<PrinterFilter>,
) -> Result<Json<serde_json::Value>, Problem> {
    configured(&app, &filter.printer)?;
    care::suggest(&filter.printer)
        .map(Json)
        .map_err(backend_error)
}
async fn body<T: serde::de::DeserializeOwned>(request: Request) -> Result<T, Problem> {
    let bytes = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .map_err(|_| bad("Use a printer care request of at most 4096 bytes."))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| bad("Use valid printer care JSON with the documented fields."))
}

fn configured(app: &App, printer: &str) -> Result<(), Problem> {
    if app.raw.queue_profile(printer).is_none() {
        return Err(bad("Choose a configured printer ID."));
    }
    Ok(())
}
