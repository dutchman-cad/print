//! These routes inherit the service's write-origin, login and body guards.
use crate::results::{self, Filter, Judgment};
use crate::server::*;

pub(super) async fn list(
    State(app): State<Shared>,
    Query(filter): Query<Filter>,
) -> Result<Json<results::Unjudged>, Problem> {
    Ok(Json(
        results::list(&app.config.storage.data_dir, &filter)
            .await
            .map_err(backend_error)?,
    ))
}
pub(super) async fn summary(
    State(app): State<Shared>,
    Query(filter): Query<Filter>,
) -> Result<Json<results::Summary>, Problem> {
    Ok(Json(
        results::summary(&app.config.storage.data_dir, &filter)
            .await
            .map_err(backend_error)?,
    ))
}
pub(super) async fn show(
    State(app): State<Shared>,
    Path(job): Path<String>,
) -> Result<Json<results::Shown>, Problem> {
    Ok(Json(
        results::show(&app.config.storage.data_dir, &job)
            .await
            .map_err(backend_error)?,
    ))
}
pub(super) async fn save(
    State(app): State<Shared>,
    Path(job): Path<String>,
    Json(judgment): Json<Judgment>,
) -> Result<(StatusCode, Json<results::Answer>), Problem> {
    Ok((
        StatusCode::CREATED,
        Json(
            results::save(&app.config.storage.data_dir, &job, judgment)
                .await
                .map_err(backend_error)?,
        ),
    ))
}
