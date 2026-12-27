//! Watched folder service routes with a simulated farm; no printer connections.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::body::Body;
use axum::http::{Request, StatusCode};
use dutchman_print::simulated::{Simulated, WallClock};
use dutchman_print::{config::Config, router, ServerConfig};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

#[tokio::test]
async fn inbox_reports_only_names_and_rejects_mutations_even_with_damaged_saved_jobs() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("private-data");
    let exports = root.path().join("export-folder");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(data.join("saved.json"), b"{damaged").unwrap();
    let mut config = Config::from_text(
        "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'",
        None,
    )
    .unwrap();
    config.folders.push(
        toml::from_str(&format!(
            "path='{}'\nprinter='demo'\ndone='keep'",
            exports.display()
        ))
        .unwrap(),
    );
    let folders = config.folders.clone();
    let raw = Arc::new(Simulated::new(config, Arc::new(WallClock)).unwrap());
    let mut settings = ServerConfig {
        folders,
        ..Default::default()
    };
    settings.storage.data_dir = data;
    settings.storage.min_free = 0;
    let service = router(raw, settings);
    let report = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let response = service
                .clone()
                .oneshot(Request::get("/api/v1/folders").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 64 << 10)
                .await
                .unwrap();
            let report: Value = serde_json::from_slice(&bytes).unwrap();
            if report[0]["last_look"].is_u64() {
                break report;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(report[0]["folder"], 1);
    assert_eq!(report[0]["name"], "export-folder");
    assert!(!report
        .to_string()
        .contains(&root.path().to_string_lossy().to_string()));
    let response = service
        .oneshot(
            Request::post("/api/v1/folders")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert!(std::fs::read_dir(exports).unwrap().next().is_none());
}
