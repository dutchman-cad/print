//! In-process HTTP and local CLI fixtures; no network sockets or printers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use dutchman_print::{
    config::Config,
    router,
    simulated::{Simulated, SystemClock},
    ServerConfig, StorageConfig,
};
use std::sync::Arc;
use tower::ServiceExt as _;
fn app(root: &std::path::Path, metrics: bool, login: bool) -> axum::Router {
    let config: Config = toml::from_str(
        "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'",
    )
    .unwrap();
    let raw = Arc::new(Simulated::new(config, Arc::new(SystemClock::default())).unwrap());
    router(
        raw,
        ServerConfig {
            metrics,
            login: login.then(|| ("user".into(), "password".into())),
            storage: StorageConfig {
                data_dir: root.into(),
                min_free: 0,
                ..StorageConfig::default()
            },
            ..ServerConfig::default()
        },
    )
}
#[tokio::test]
async fn metrics_defaults_off_and_statistics_share_api_authentication_and_origin_policy() {
    let dir = tempfile::tempdir().unwrap();
    let off = app(dir.path(), false, false);
    assert_eq!(
        off.oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let dir = tempfile::tempdir().unwrap();
    let on = app(dir.path(), true, true);
    for route in ["/metrics", "/api/v1/statistics"] {
        let response = on
            .clone()
            .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = on
            .clone()
            .oneshot(
                Request::builder()
                    .uri(route)
                    .header("Authorization", "Basic dXNlcjpwYXNzd29yZA==")
                    .header("Origin", "https://untrusted.invalid")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = on
            .clone()
            .oneshot(
                Request::builder()
                    .uri(route)
                    .header("Authorization", "Basic dXNlcjpwYXNzd29yZA==")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
#[tokio::test]
async fn metrics_use_fixed_labels_and_prometheus_content_type() {
    let dir = tempfile::tempdir().unwrap();
    let on = app(dir.path(), true, false);
    let response = on
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let body = String::from_utf8(
        to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("dutchman_print_printers{state=\"idle\"} 1"));
    assert!(body.contains("dutchman_print_prints_total{outcome=\"unknown\"} 0"));
    assert!(body.contains("dutchman_print_queue_length 0"));
    assert!(body.contains("dutchman_print_status_age_seconds "));
    assert!(!body.contains("demo"));
    assert!(!body.contains("file="));
}
#[tokio::test]
async fn damaged_statistics_do_not_stop_service_or_status_reads() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("statistics.json"), "broken").unwrap();
    let app = app(dir.path(), true, false);
    for uri in ["/api/v1/statistics", "/api/v1/printers", "/healthz"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
#[test]
fn cli_reads_only_local_history_without_a_printer_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("history.jsonl"),"{\"printer\":\"demo\",\"printer_kind\":\"simulated\",\"outcome\":\"done\",\"ended_at\":\"2026-12-21T01:00:00Z\",\"duration_seconds\":3600}\n").unwrap();
    for flags in [
        vec!["--json"],
        vec!["--csv"],
        vec!["--by", "month"],
        vec!["--week"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(root.join("missing.toml"))
            .arg("--data-dir")
            .arg(root)
            .arg("stats")
            .args(&flags)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        if flags == ["--json"] {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["totals"]["hours"], 1.0);
        } else if flags == ["--csv"] {
            assert!(text.starts_with("group,count,"));
        } else {
            assert!(text.contains("summary") || text.contains("statistics"));
        }
    }
}

#[tokio::test]
async fn unauthenticated_host_policy_also_applies_to_statistics_and_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), true, false);
    for uri in ["/metrics", "/api/v1/statistics"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("Host", "untrusted.invalid")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
