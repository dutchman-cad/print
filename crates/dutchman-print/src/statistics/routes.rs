//! Nested in server so the normal guard and response policy cover both routes.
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
pub(super) async fn metrics(State(app): State<Shared>) -> Result<Response, Problem> {
    if !app.config.metrics {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if let Ok(_refresh) = app.statistics.refresh.try_lock() {
        if let Ok(Ok(printers)) =
            tokio::time::timeout(Duration::from_secs(5), app.raw.printers()).await
        {
            *app.statistics.snapshot.lock().await = Some((std::time::Instant::now(), printers));
        }
    }
    let report = crate::statistics::query(
        &app.config.storage.data_dir,
        &crate::statistics::Filter::default(),
        time::OffsetDateTime::now_utc(),
    )
    .await
    .map_err(backend_error)?;
    let queue = app.queue.lock().await.len();
    let snapshot = app.statistics.snapshot.lock().await;
    let (printers, age) = snapshot
        .as_ref()
        .map_or((&[][..], None), |(when, printers)| {
            (printers.as_slice(), Some(when.elapsed().as_secs_f64()))
        });
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        crate::statistics::http::prometheus(printers, &report.totals, queue, age),
    )
        .into_response())
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;

pub(super) async fn decorate(app: &Shared, mut job: Job) -> Job {
    crate::statistics::decorate(
        &app.config.storage.data_dir,
        app.raw.as_ref(),
        &job.printer,
        &mut job.estimate,
    )
    .await;
    job
}
