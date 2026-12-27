//! End-to-end backup through serve, with a simulated fleet and loopback HTTP only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "helpers/recovery_service.rs"]
mod service;
use dutchman_print::backup;
use serde_json::{json, Value};
use service::{request, request_bytes, start_config};
use std::io::{Cursor, Write as _};
use std::path::Path;
const CONFIG: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n[[printers]]\nid='spare'\nname='Spare'\nmodel='Example'\n";

async fn confirmed(
    address: &str,
    action: &str,
    printer: &str,
    job: Option<&str>,
    path: &str,
) -> Value {
    let (code, challenge) = request(
        address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":action,"printer":printer,"job":job}),
    )
    .await;
    assert_eq!(code, 201, "{challenge}");
    let (code, result) = request(
        address,
        "POST",
        path,
        json!({"confirmation":challenge["id"]}),
    )
    .await;
    assert!([200, 204].contains(&code), "{code}: {result}");
    result
}
async fn prepare(address: &str, printer: &str) -> String {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    let (code, job) = request_bytes(
        address,
        "POST",
        &format!("/api/v1/jobs?printer={printer}&name=Part"),
        "model/3mf",
        zip.finish().unwrap().into_inner(),
    )
    .await;
    assert_eq!(code, 201, "{job}");
    job["id"].as_str().unwrap().into()
}
fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(args)
        .arg("--config")
        .arg(root.join("config.toml"))
        .arg("--data-dir")
        .arg(root.join("data"))
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_running_farm_restores_queue_history_without_sending_actions() {
    let old = tempdir();
    let (_old_service, address) = start_config(old.path(), Some(CONFIG.into())).await;
    let running = prepare(&address, "demo").await;
    let queued = prepare(&address, "spare").await;
    confirmed(
        &address,
        "clear",
        "demo",
        None,
        "/api/v1/printers/demo/clear",
    )
    .await;
    confirmed(
        &address,
        "clear",
        "spare",
        None,
        "/api/v1/printers/spare/clear",
    )
    .await;
    confirmed(
        &address,
        "start",
        "demo",
        Some(&running),
        &format!("/api/v1/jobs/{running}/start"),
    )
    .await;
    let (code, entry) = request(
        &address,
        "POST",
        "/api/v1/queue",
        json!({"job":queued,"target":"spare"}),
    )
    .await;
    assert_eq!(code, 201, "{entry}");
    let (code, pending_stop) = request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"stop","printer":"demo"}),
    )
    .await;
    assert_eq!(code, 201, "{pending_stop}");
    // Flush audit writes by reading history before taking the snapshot.
    let (code, history) = request(&address, "GET", "/api/v1/history", Value::Null).await;
    assert_eq!(code, 200, "{history}");
    let archive = old.path().join("farm.backup");
    let output = cli(old.path(), &["backup", "create", archive.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let checked = cli(
        old.path(),
        &["backup", "check", archive.to_str().unwrap(), "--json"],
    );
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["jobs"], 2);
    assert_eq!(checked["queue_entries"], 1);
    assert!(checked["history_records"].as_u64().unwrap() >= 2);
    let new = tempdir();
    backup::restore(&archive, &new.path().join("data")).unwrap();
    let (_new_service, restored) = start_config(new.path(), Some(CONFIG.into())).await;
    let (code, queue) = request(&restored, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{queue}");
    assert_eq!(queue[0]["id"], entry["id"]);
    assert_eq!(queue[0]["job"], queued);
    let (_, printers) = request(&restored, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(printers[0]["state"], "printing");
    assert_eq!(printers[1]["state"], "idle");
    assert_eq!(printers[1]["needs_clearing"], true);
    let (_, restored_history) = request(&restored, "GET", "/api/v1/history", Value::Null).await;
    assert_eq!(restored_history, history);
    // A Stop reviewed before backup is never sent after restore, even on explicit replay.
    let (code, _) = request(
        &restored,
        "POST",
        "/api/v1/printers/demo/stop",
        json!({"confirmation":pending_stop["id"]}),
    )
    .await;
    assert!((400..500).contains(&code));
    let (_, printers) = request(&restored, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(printers[0]["state"], "printing");
    // Stop and Cancel still work with fresh confirmations after the restore.
    confirmed(
        &restored,
        "cancel",
        "demo",
        Some(&running),
        &format!("/api/v1/jobs/{running}/cancel"),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_uncertain_start_stays_attempted_after_serve_restore() {
    let old = tempdir();
    let config = format!("{CONFIG}uncertain_controls=['start']\n");
    let (_service, address) = start_config(old.path(), Some(config.clone())).await;
    let job = prepare(&address, "spare").await;
    confirmed(
        &address,
        "clear",
        "spare",
        None,
        "/api/v1/printers/spare/clear",
    )
    .await;
    let (code, entry) = request(
        &address,
        "POST",
        "/api/v1/queue",
        json!({"job":job,"target":"spare"}),
    )
    .await;
    assert_eq!(code, 201, "{entry}");
    let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
    let (code, challenge) = request(
        &address,
        "POST",
        &format!("{path}/confirmations"),
        json!({"printer":"spare"}),
    )
    .await;
    assert_eq!(code, 201, "{challenge}");
    let (code, uncertain) = request(
        &address,
        "POST",
        &format!("{path}/dispatch"),
        json!({"confirmation":challenge["id"]}),
    )
    .await;
    assert!((400..600).contains(&code), "{uncertain}");
    assert!(uncertain.get("sent").is_none());
    let archive = old.path().join("backup");
    backup::create(&old.path().join("data"), &archive, None).unwrap();
    let new = tempdir();
    backup::restore(&archive, &new.path().join("data")).unwrap();
    let (_restored, address) = start_config(new.path(), Some(config)).await;
    let (code, queue) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{queue}");
    assert_eq!(queue[0]["attempted"], true);
    let (code, refusal) = request(
        &address,
        "POST",
        &format!("{path}/dispatch"),
        json!({"confirmation":challenge["id"]}),
    )
    .await;
    assert!((400..500).contains(&code), "{refusal}");
    assert!(refusal["error"]
        .as_str()
        .unwrap()
        .contains("already attempted"));
    let (_, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(printers[1]["state"], "idle");
    // An active service's folder is always refused as a restore destination.
    assert!(backup::restore(&archive, &new.path().join("data")).is_err());
}

fn tempdir() -> tempfile::TempDir {
    let root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.lane/backup-tests");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(std::fs::canonicalize(root).unwrap()).unwrap()
}

#[test]
fn backup_restore_cli_explains_that_later_prints_are_waiting_again() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let archive = dir.path().join("backup");
    backup::create(&data, &archive, None).unwrap();
    let new = tempdir();
    let output = cli(
        new.path(),
        &["backup", "restore", archive.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Jobs printed after this backup was made are listed as waiting again, so check the queue before starting anything; nothing starts by itself."));
}
