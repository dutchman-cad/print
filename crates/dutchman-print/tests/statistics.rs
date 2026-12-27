//! In-process HTTP and local CLI fixtures; no network sockets or printers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::Body,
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
fn app(root: &std::path::Path, login: bool) -> axum::Router {
    let config: Config = toml::from_str(
        "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'",
    )
    .unwrap();
    let raw = Arc::new(Simulated::new(config, Arc::new(SystemClock::default())).unwrap());
    router(
        raw,
        ServerConfig {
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
async fn statistics_share_api_authentication_and_origin_policy() {
    let dir = tempfile::tempdir().unwrap();
    let on = app(dir.path(), true);
    for route in ["/api/v1/statistics"] {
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
async fn unauthenticated_host_policy_also_applies_to_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), false);
    for uri in ["/api/v1/statistics"] {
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
