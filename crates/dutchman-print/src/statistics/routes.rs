//! Nested in server so the normal guard and response policy cover the statistics route.
use super::*;
pub(super) async fn stats(
    State(app): State<Shared>,
    Query(filter): Query<crate::statistics::Filter>,
) -> Result<Json<crate::statistics::Report>, Problem> {
    Ok(Json(
        crate::statistics::query(
            &app.config.storage.data_dir,
            &filter,
            time::OffsetDateTime::now_utc(),
        )
        .await
        .map_err(backend_error)?,
    ))
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;
