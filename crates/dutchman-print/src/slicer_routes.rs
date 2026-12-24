//! The two routes a slicer's "Upload" button uses. The guard has already checked the key.

use super::{create_job, Problem, Shared};
use crate::slicer_upload::Rest;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use std::time::Duration;

/// `text` starts with the name slicers look for before they accept a host.
pub(super) async fn version() -> Json<serde_json::Value> {
    let version = env!("CARGO_PKG_VERSION");
    Json(serde_json::json!({
        "api": "0.1",
        "server": version,
        "text": format!("OctoPrint upload for Dutchman Print {version}"),
    }))
}

/// Stores the file for review. It never starts, selects, or queues anything.
pub(super) async fn upload(
    State(app): State<Shared>,
    request: Request,
) -> Result<impl IntoResponse, Problem> {
    let (request, rest) = Rest::of(request);
    let job = match create_job(&app, request).await {
        Ok(job) => job,
        Err(problem) => {
            rest.discard(app.config.storage.max_upload, Duration::from_secs(60))
                .await;
            // The limit can be met before the file is recognized, with a less clear message.
            if problem.0 == StatusCode::PAYLOAD_TOO_LARGE {
                let message = "The upload is too big. Choose a smaller file.";
                return Err((problem.0, message.into()));
            }
            return Err(problem);
        }
    };
    let resource = format!("/api/v1/jobs/{}", job.id);
    let answer = serde_json::json!({
        "files": {"local": {
            "name": job.name,
            "path": job.name,
            "origin": "local",
            "refs": {"resource": resource},
        }},
        "done": true,
        "effectiveSelect": false,
        "effectivePrint": false,
    });
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, resource)],
        Json(answer),
    ))
}
