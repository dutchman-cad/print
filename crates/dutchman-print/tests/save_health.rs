//! Failed saves through the real service, using only a simulated printer on loopback.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "helpers/recovery_service.rs"]
mod service;

use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt as _;

struct RestorePermissions(std::path::PathBuf, std::fs::Permissions);
impl Drop for RestorePermissions {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, self.1.clone());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_save_is_reported_without_blocking_stop_and_clears_after_recovery() {
    if rustix::process::geteuid().is_root() {
        eprintln!("Skipping failed-save permission test: root can write read-only folders.");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let (_service, address) = service::start(root.path()).await;
    let data = root.path().join("data");
    let (code, health) = service::request(&address, "GET", "/healthz", Value::Null).await;
    assert_eq!(code, 200, "{health}");
    assert!(health.get("last_save_failed_at").is_none());
    let (code, printers) = service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["state"], "printing");
    assert!(printers[0].get("last_save_failed_at").is_none());

    let permissions = std::fs::metadata(&data).unwrap().permissions();
    let restore = RestorePermissions(data.clone(), permissions);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Atomic saves need write access to the directory, even if the old file is writable.
    let (code, stop) = service::request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"stop", "printer":"demo"}),
    )
    .await;
    assert_eq!(code, 201, "{stop}");
    let (code, health) = service::request(&address, "GET", "/healthz", Value::Null).await;
    assert_eq!(code, 200, "{health}");
    assert!(health["last_save_failed_at"].is_u64(), "{health}");

    // Parse the published example, so documentation keys cannot drift from the service.
    let docs = include_str!("../../../docs/print-api.md");
    let example = docs
        .split_once("<!-- failed-save-health-example -->")
        .unwrap()
        .1
        .split_once("```json\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    let example: Value = serde_json::from_str(example).unwrap();
    let example_object = example.as_object().unwrap();
    let health_object = health.as_object().unwrap();
    assert_eq!(
        example_object
            .keys()
            .collect::<std::collections::BTreeSet<_>>(),
        health_object
            .keys()
            .collect::<std::collections::BTreeSet<_>>()
    );
    assert_eq!(example["service"], health["service"]);
    assert_eq!(example["api"], health["api"]);
    assert!(example["last_save_failed_at"].is_u64());

    let (code, printers) = service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(
        printers[0]["last_save_failed_at"],
        health["last_save_failed_at"]
    );
    // Controls list supported actions, not live state, so a failed save leaves them alone.
    assert_eq!(
        printers[0]["controls"],
        json!(["start", "pause", "resume", "cancel", "stop", "clear"])
    );

    let (code, stopped) = service::request(
        &address,
        "POST",
        "/api/v1/printers/demo/stop",
        json!({"confirmation":stop["id"]}),
    )
    .await;
    assert_eq!(code, 500, "{stopped}");
    assert_eq!(stopped["error"], "Stop was sent. Cannot keep the job files. Check the private data folder and the printer's status.");
    let (code, printers) = service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["state"], "idle");
    assert_eq!(printers[0]["needs_clearing"], true);
    assert!(printers[0]["last_save_failed_at"].is_u64());
    let (code, health) = service::request(&address, "GET", "/healthz", Value::Null).await;
    assert_eq!(code, 200, "{health}");
    assert!(health["last_save_failed_at"].is_u64());

    std::fs::set_permissions(&data, restore.1.clone()).unwrap();
    drop(restore);
    let (code, clear) = service::request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"clear", "printer":"demo"}),
    )
    .await;
    assert_eq!(code, 201, "{clear}");
    let (code, cleared) = service::request(
        &address,
        "POST",
        "/api/v1/printers/demo/clear",
        json!({"confirmation":clear["id"]}),
    )
    .await;
    assert_eq!(code, 204, "{cleared}");
    let (code, health) = service::request(&address, "GET", "/healthz", Value::Null).await;
    assert_eq!(code, 200, "{health}");
    assert!(health.get("last_save_failed_at").is_none(), "{health}");
    let (code, printers) = service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert!(
        printers[0].get("last_save_failed_at").is_none(),
        "{printers}"
    );
    assert_eq!(printers[0]["needs_clearing"], false);
}
