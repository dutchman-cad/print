//! Shared assertions for the public controls contract.
#![allow(dead_code)]
use axum::{body::Body, http::Request, Router};
use dutchman_print::{config::Config, printers::Printers};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

pub const ALL: &[&str] = &["start", "pause", "resume", "cancel", "stop", "clear"];

pub fn app(config: Config) -> (tempfile::TempDir, Router) {
    app_backend(Arc::new(Printers::new(config).unwrap()))
}
pub fn app_backend(
    backend: Arc<dyn dutchman_print::backend::Backend>,
) -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
    let app = dutchman_print::router(backend, settings);
    (dir, app)
}
pub async fn listed(app: &Router, expected: &[&str]) {
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/printers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let printers: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(printers[0]["controls"], json!(expected));
}
pub async fn unsupported(app: &Router, printer: &str, actions: &[&str]) {
    for action in actions {
        let request = Request::post("/api/v1/confirmations")
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"printer":printer,"action":action}).to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 409, "{action}");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!body["error"].as_str().unwrap().is_empty());
        if !matches!(*action, "start" | "cancel") {
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/v1/printers/{printer}/{action}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 409, "{action} route");
        }
    }
}

/// Mutate exactly one optional leaf in an otherwise valid synthetic response.
pub fn optional(mut value: Value, change: &Option<(String, Option<Value>)>) -> Value {
    if let Some((pointer, replacement)) = change {
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        if let Some(object) = value.pointer_mut(parent).and_then(Value::as_object_mut) {
            if let Some(replacement) = replacement {
                object.insert(key.into(), replacement.clone());
            } else {
                object.remove(key);
            }
        }
    }
    value
}

pub async fn optional_list(config: Config, field: &str) {
    use dutchman_print::backend::{Backend, PrinterState};
    let kind = config.printers[0].kind.clone();
    let printers = Printers::new(config).unwrap().printers().await.unwrap();
    assert_eq!(printers.len(), 1);
    let printer = &printers[0];
    assert_eq!(printer.state, PrinterState::Printing);
    let value = serde_json::to_value(printer).unwrap();
    assert!(value[field].is_null(), "{field}: {value}");
    assert!(!value.as_object().unwrap().contains_key(field));
    let text = dutchman_print::text_report(&printers);
    assert!(!text.contains("null"));
    if field == "progress" {
        assert!(!text.contains('%'));
    }
    if field == "seconds_left" {
        assert!(!text.contains("s left"));
    }
    // Repetier-Server can stop only a job Print started.
    if printer.job_id.is_some() && kind.as_deref() != Some("repetier") {
        assert!(printer.controls.iter().any(|c| c == "stop"));
    }
}

/// Include healthy storage as the command baseline, then damage each saved file independently.
pub const STOP_FILES: &[Option<&str>] = &[
    None,
    Some("jobs.json"),
    Some("queue.json"),
    Some("confirmations.json"),
];
pub const DAMAGED: &[u8] = b"{damaged saved file\n";
pub fn stop_app(config: Config, file: Option<&str>) -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(file) = file {
        std::fs::write(dir.path().join(file), DAMAGED).unwrap();
    }
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings);
    (dir, app)
}
pub fn unchanged(dir: &std::path::Path, file: Option<&str>) {
    if let Some(file) = file {
        assert_eq!(std::fs::read(dir.join(file)).unwrap(), DAMAGED, "{file}");
    }
}
pub async fn confirmed_stop(app: &Router, printer: &str) {
    async fn send(app: &Router, request: Request<Body>, expected: u16) -> Value {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            app.clone().oneshot(request),
        )
        .await
        .unwrap()
        .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(
            status.as_u16(),
            expected,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    let listed = send(
        app,
        Request::get("/api/v1/printers")
            .body(Body::empty())
            .unwrap(),
        200,
    )
    .await;
    assert_eq!(listed[0]["state"], "printing");
    assert!(listed[0]["controls"]
        .as_array()
        .unwrap()
        .contains(&json!("stop")));
    let route = format!("/api/v1/printers/{printer}/stop");
    send(app, Request::post(&route).body(Body::empty()).unwrap(), 403).await;
    let challenge = send(
        app,
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":"stop","printer":printer}).to_string(),
            ))
            .unwrap(),
        201,
    )
    .await;
    let stopped = send(
        app,
        Request::post(&route)
            .header("content-type", "application/json")
            .header("Plugin-Confirmation", "a".repeat(64))
            .body(Body::from(
                json!({"confirmation":challenge["id"]}).to_string(),
            ))
            .unwrap(),
        200,
    )
    .await;
    assert_eq!(stopped["state"], "idle");
    send(
        app,
        Request::post(&route)
            .header("content-type", "application/json")
            .header("Plugin-Confirmation", "b".repeat(64))
            .body(Body::from(
                json!({"confirmation":challenge["id"]}).to_string(),
            ))
            .unwrap(),
        409,
    )
    .await;
}
