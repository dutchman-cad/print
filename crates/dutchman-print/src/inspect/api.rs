//! A separate admission limit keeps inspection work away from machine actions.
use axum::{
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use tokio::sync::Semaphore;
static INSPECTIONS: Semaphore = Semaphore::const_new(1);

pub async fn inspect(bytes: Bytes) -> Response {
    let Ok(permit) = INSPECTIONS.try_acquire() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Inspection is busy. Try again later.",
        )
            .into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        super::scan(std::io::Cursor::new(bytes), |_| Ok(()))
    })
    .await;
    match result {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(message)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"message":message})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Inspection failed. Try a smaller file.",
        )
            .into_response(),
    }
}
