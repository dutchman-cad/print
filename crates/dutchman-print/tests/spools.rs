//! Person-maintained spools: synthetic files and in-process simulated printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use dutchman_print::{
    backend::{Backend, Options},
    config, new_job_id, router_with_shutdown,
    safety::Safety,
    simulated::{Clock, Simulated},
    spools::{self, Change},
    ServerConfig,
};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt as _;
const CONFIG: &str =
    "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n";
#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
fn farm(root: &Path, clock: Arc<TestClock>) -> (Router, Arc<Safety>) {
    let backend = Arc::new(
        Simulated::new(
            toml::from_str::<config::Config>(CONFIG).unwrap(),
            clock.clone(),
        )
        .unwrap(),
    );
    let mut settings = ServerConfig {
        clock,
        ..Default::default()
    };
    settings.storage.data_dir = root.into();
    settings.storage.min_free = 0;
    router_with_shutdown(backend, settings)
}
async fn request(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("Plugin-Confirmation", new_job_id().unwrap().repeat(2))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        },
    )
}
async fn add(root: &Path, name: &str, left: u64) -> String {
    let report = spools::change(
        root,
        Change::Add {
            name: name.into(),
            material: "PLA".into(),
            color: None,
            left,
        },
    )
    .await
    .unwrap();
    report.spools.last().unwrap().id.clone()
}
async fn load(root: &Path, id: &str, slot: u8) {
    spools::change(
        root,
        Change::Load {
            id: id.into(),
            printer: "demo".into(),
            slot,
        },
    )
    .await
    .unwrap();
}
fn gcode(root: &Path, weight: Option<&str>, material: &str) -> std::path::PathBuf {
    let path = root.join("part.gcode");
    let weight = weight.map_or(String::new(), |w| format!("; filament used [g] = {w}\n"));
    std::fs::write(&path, format!("; nozzle_diameter = 0.4\n; filament_type = {material}\n; estimated printing time (normal mode) = 100s\n{weight}G28\nM104 S0\nM140 S0\n")).unwrap();
    path
}
async fn prepare(root: &Path, safety: &Safety, weight: Option<&str>, material: &str) -> String {
    let id = new_job_id().unwrap();
    safety
        .prepare(
            &id,
            &gcode(root, weight, material),
            "demo",
            Options::default(),
        )
        .await
        .unwrap();
    id
}
#[tokio::test]
async fn spools_review_text_too_little_enough_unknown_and_material() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let spool = add(root, "Black PLA", 1800).await;
    load(root, &spool, 0).await;
    let (_, safety) = farm(root, Arc::default());
    let id = prepare(root, &safety, Some("212"), "PLA").await;
    let job = safety.job(&id).await.unwrap();
    let expected = "This print needs 212 g. The spool \"Black PLA\" has about 180 g left. Change the spool or be ready to add filament.";
    assert!(job.estimate.note.unwrap().contains(expected));
    assert_eq!(job.estimate.spools[0].note.as_deref(), Some(expected));
    spools::change(
        root,
        Change::Set {
            id: spool.clone(),
            left: 2120,
        },
    )
    .await
    .unwrap();
    let id = prepare(root, &safety, Some("212"), "PLA").await;
    assert!(safety.job(&id).await.unwrap().estimate.spools[0]
        .note
        .is_none());
    let id = prepare(root, &safety, None, "PLA").await;
    assert!(safety.job(&id).await.unwrap().estimate.spools[0]
        .required_tenths
        .is_none());
    assert!(safety.job(&id).await.unwrap().estimate.spools[0]
        .note
        .is_none());
    let id = prepare(root, &safety, Some("10"), "PETG").await;
    assert_eq!(safety.job(&id).await.unwrap().estimate.spools[0].note.as_deref(), Some("The file uses PETG in slot 0. The spool \"Black PLA\" is PLA. Check the material before printing."));
    spools::change(
        root,
        Change::Unload {
            printer: "demo".into(),
            slot: 0,
        },
    )
    .await
    .unwrap();
    let id = prepare(root, &safety, Some("212"), "PLA").await;
    assert!(safety.job(&id).await.unwrap().estimate.spools.is_empty());
}
#[tokio::test]
async fn spools_multiple_filaments_done_and_replay_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(TestClock::default());
    let one = add(root, "Same name", 1000).await;
    let two = add(root, "Same name", 1000).await;
    assert_ne!(one, two);
    load(root, &one, 0).await;
    load(root, &two, 1).await;
    let (_, safety) = farm(root, clock.clone());
    let id = prepare(root, &safety, Some("20, 30"), "PLA;PLA").await;
    assert_eq!(safety.job(&id).await.unwrap().estimate.spools.len(), 2);
    safety.clear("demo").await.unwrap();
    safety.start(&id).await.unwrap();
    clock.0.store(101, Ordering::SeqCst);
    assert_eq!(
        safety.job(&id).await.unwrap().state,
        dutchman_print::backend::JobState::Done
    );
    safety.flush_history().await;
    // No spool-list read until the owner has shut down: replay starts from durable history.
    safety.shutdown().await.unwrap();
    drop(safety);
    let list = spools::change(root, Change::List).await.unwrap();
    assert_eq!(list.spools[0].left_tenths, 800);
    assert_eq!(list.spools[1].left_tenths, 700);
    let twice = spools::change(root, Change::List).await.unwrap();
    assert_eq!(twice.spools[0].left_tenths, 800);
    assert_eq!(twice.spools[1].left_tenths, 700);
}
#[tokio::test]
async fn spools_partial_and_unknown_history_are_accounted_once() {
    for outcome in [
        "stopped",
        "cancelled",
        "failed",
        "ended",
        "unresolved_after_restart",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let spool = add(root, "PLA", 1000).await;
        let id = new_job_id().unwrap();
        let record = json!({"printer":"demo", "printer_kind":"simulated", "job_id":id, "outcome":outcome,
            "started_at":"2026-12-25T00:00:00Z", "ended_at":"2026-12-25T00:01:00Z", "progress":0.4,
            "estimate":{"spools":[{"spool":spool,"slot":0,"required_tenths":500,"note":null}]}});
        std::fs::write(root.join("history.jsonl"), format!("{record}\n")).unwrap();
        for _ in 0..2 {
            let report = spools::change(root, Change::List).await.unwrap();
            if ["stopped", "cancelled", "failed"].contains(&outcome) {
                assert_eq!(report.spools[0].left_tenths, 800);
                assert!(report.spools[0].estimated);
            } else {
                assert_eq!(report.spools[0].left_tenths, 1000);
                assert!(report.spools[0].unaccounted_jobs.contains(&id));
            }
        }
    }
}
#[tokio::test]
async fn spools_simulated_stop_at_forty_percent_retains_last_progress() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(TestClock::default());
    let spool = add(root, "PLA", 1000).await;
    load(root, &spool, 0).await;
    let (_, safety) = farm(root, clock.clone());
    let id = prepare(root, &safety, Some("50"), "PLA").await;
    safety.clear("demo").await.unwrap();
    safety.start(&id).await.unwrap();
    clock.0.store(40, Ordering::SeqCst);
    assert_eq!(safety.job(&id).await.unwrap().progress, Some(0.4));
    safety.flush_history().await;
    let live = safety.printer("demo").await.unwrap();
    safety
        .stop(
            "demo",
            live.job_id.as_deref().unwrap(),
            live.job_name.as_deref().unwrap_or(""),
            live.job_path.as_deref(),
        )
        .await
        .unwrap();
    safety.flush_history().await;
    let list = spools::change(root, Change::List).await.unwrap();
    assert_eq!(list.spools[0].left_tenths, 800);
    assert!(list.spools[0].estimated);
}
#[tokio::test]
async fn spools_concurrent_writers_do_not_lose_additions_or_deductions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (one, two) = tokio::join!(add(root, "one", 1000), add(root, "two", 2000));
    assert_ne!(one, two);
    assert_eq!(
        spools::change(root, Change::List)
            .await
            .unwrap()
            .spools
            .len(),
        2
    );
    let record = json!({"printer":"demo","printer_kind":"simulated","job_id":new_job_id().unwrap(),"outcome":"done",
        "started_at":"2026-12-25T00:00:00Z","ended_at":"2026-12-25T00:01:00Z",
        "estimate":{"spools":[{"spool":one,"slot":0,"required_tenths":100}]}});
    std::fs::write(root.join("history.jsonl"), format!("{record}\n")).unwrap();
    let (first, second) = tokio::join!(
        spools::change(root, Change::List),
        spools::change(root, Change::List)
    );
    for report in [first.unwrap(), second.unwrap()] {
        assert_eq!(
            report
                .spools
                .iter()
                .find(|s| s.id == one)
                .unwrap()
                .left_tenths,
            900
        );
    }
}
#[tokio::test]
async fn spools_damaged_and_oversized_files_are_kept_aside() {
    for bytes in [b"invalid".to_vec(), vec![b' '; (4 << 20) + 1]] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("spools.json"), &bytes).unwrap();
        let report = spools::change(root, Change::List).await.unwrap();
        assert!(report.spools.is_empty());
        assert_eq!(report.warnings.len(), 1);
        let kept = std::fs::read_dir(root)
            .unwrap()
            .map(|p| p.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("spools.damaged-")
            })
            .unwrap();
        assert_eq!(std::fs::read(kept).unwrap(), bytes);
        let (_, safety) = farm(root, Arc::default());
        let id = prepare(root, &safety, Some("1"), "PLA").await;
        assert!(safety.job(&id).await.unwrap().estimate.spools.is_empty());
    }
}
#[tokio::test]
async fn spools_routes_cover_all_mutations_and_request_guards() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (app, _) = farm(root, Arc::default());
    let (status, report) = request(
        &app,
        "POST",
        "/api/v1/spools",
        json!({"name":"Black PLA","material":"PLA","left":180,"color":"Black"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{report}");
    let id = report["spools"][0]["id"].as_str().unwrap();
    for (path, body) in [
        (format!("/api/v1/spools/{id}/set"), json!({"left":200.1})),
        (
            format!("/api/v1/spools/{id}/load"),
            json!({"printer":"demo","slot":1}),
        ),
        (
            "/api/v1/spools/unload".into(),
            json!({"printer":"demo","slot":1}),
        ),
    ] {
        let (status, reply) = request(&app, "POST", &path, body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    assert_eq!(
        request(&app, "GET", "/api/v1/spools", Value::Null).await.1["spools"][0]["left_tenths"],
        2001
    );
    for body in [
        json!({"left":-1}),
        json!({"left":1.23}),
        json!({"left":1,"extra":true}),
        json!({"left":"1"}),
    ] {
        assert!(
            !request(&app, "POST", &format!("/api/v1/spools/{id}/set"), body)
                .await
                .0
                .is_success()
        );
    }
    assert!(!request(
        &app,
        "POST",
        &format!("/api/v1/spools/{id}/load"),
        json!({"printer":"demo","slot":16})
    )
    .await
    .0
    .is_success());
    assert!(!request(&app, "GET", "/api/v1/spools?extra=1", Value::Null)
        .await
        .0
        .is_success());
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/spools")
                .header("content-type", "application/json")
                .header("sec-fetch-site", "cross-site")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/spools")
                .header("content-type", "application/json")
                .body(Body::from(" ".repeat(4097)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        request(&app, "DELETE", &format!("/api/v1/spools/{id}"), Value::Null)
            .await
            .0,
        StatusCode::OK
    );
    assert!(
        request(&app, "GET", "/api/v1/spools", Value::Null).await.1["spools"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
#[tokio::test]
async fn spools_http_prepared_job_contains_review_note() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (app, _) = farm(root, Arc::default());
    let spool = add(root, "Black PLA", 1800).await;
    load(root, &spool, 0).await;
    let file = std::fs::read(gcode(root, Some("212"), "PLA")).unwrap();
    let response = app
        .oneshot(
            Request::post("/api/v1/jobs?printer=demo")
                .header("content-type", "text/x.gcode")
                .body(Body::from(file))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let value: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(value["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("The spool \"Black PLA\" has about 180 g left."));
}
#[tokio::test]
async fn spools_stop_while_spool_storage_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (app, safety) = farm(root, Arc::default());
    let spool = add(root, "Black PLA", 1000).await;
    load(root, &spool, 0).await;
    let id = prepare(root, &safety, Some("50"), "PLA").await;
    safety.clear("demo").await.unwrap();
    safety.start(&id).await.unwrap();
    // Move aside rather than deleting: the path now deliberately cannot hold a file.
    std::fs::rename(root.join("spools.json"), root.join("kept-spools.json")).unwrap();
    std::fs::create_dir(root.join("spools.json")).unwrap();
    assert!(spools::change(root, Change::Set { id: spool, left: 5 })
        .await
        .is_err());
    // Real HTTP confirmation and Stop still succeed through the service.
    let (status, challenge) = request(
        &app,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"stop","printer":"demo"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{challenge}");
    let (status, reply) = request(
        &app,
        "POST",
        "/api/v1/printers/demo/stop",
        json!({"confirmation":challenge["id"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        safety.job(&id).await.unwrap().state,
        dutchman_print::backend::JobState::Cancelled
    );
}
fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--data-dir")
        .arg(root)
        .arg("spool")
        .args(args)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env_remove("DUTCHMAN_PRINT_DATA")
        .output()
        .unwrap()
}
#[test]
fn spools_cli_every_command_json_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let output = cli(
        &root,
        &[
            "add",
            "--name",
            "Black PLA",
            "--material",
            "PLA",
            "--color",
            "Black",
            "--left",
            "750",
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = value["spools"][0]["id"].as_str().unwrap();
    for args in [
        vec!["set", id, "--left", "180.5"],
        vec!["load", id, "--printer", "demo", "--slot", "1"],
        vec!["unload", "--printer", "demo", "--slot", "1"],
        vec!["list"],
    ] {
        let output = cli(&root, &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let listed: Value = serde_json::from_slice(&cli(&root, &["list", "--json"]).stdout).unwrap();
    assert_eq!(listed["spools"][0]["left_tenths"], 1805);
    let output = cli(&root, &["set", id, "--left", "1.23", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(serde_json::from_slice::<Value>(&output.stdout)
        .unwrap()
        .get("error")
        .is_some());
    let output = cli(&root, &["remove", id, "--json"]);
    assert!(output.status.success());
    assert!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["spools"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn spools_two_command_processes_share_the_file_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    dutchman_serve::prepare_data_dir(&root).unwrap();
    let mut children = Vec::new();
    for name in ["one", "two"] {
        children.push(
            std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--data-dir")
                .arg(&root)
                .args([
                    "spool",
                    "add",
                    "--name",
                    name,
                    "--material",
                    "PLA",
                    "--left",
                    "100",
                    "--json",
                ])
                .env_remove("DUTCHMAN_PRINT_CONFIG")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let report: Value = serde_json::from_slice(&cli(&root, &["list", "--json"]).stdout).unwrap();
    assert_eq!(report["spools"].as_array().unwrap().len(), 2);
}
#[tokio::test]
async fn spools_routes_require_the_service_login() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(
        Simulated::new(
            toml::from_str(CONFIG).unwrap(),
            Arc::new(TestClock::default()),
        )
        .unwrap(),
    );
    let mut settings = ServerConfig {
        login: Some(("user".into(), "password".into())),
        ..Default::default()
    };
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let (app, _) = router_with_shutdown(backend, settings);
    for method in ["GET", "POST"] {
        assert_eq!(
            request(&app, method, "/api/v1/spools", json!({})).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
}
#[test]
fn spools_cli_print_review_has_the_note_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let config = dir.path().join("print.toml");
    std::fs::write(&config, CONFIG).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let report: Value = serde_json::from_slice(
        &cli(
            &root,
            &[
                "add",
                "--name",
                "Black PLA",
                "--material",
                "PLA",
                "--left",
                "180",
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    let id = report["spools"][0]["id"].as_str().unwrap();
    assert!(cli(&root, &["load", id, "--printer", "demo"])
        .status
        .success());
    let path = gcode(dir.path(), Some("212"), "PLA");
    for json in [false, true] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(&root)
            .arg("print")
            .arg(&path)
            .args(["--printer", "demo"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        // Text review reaches the terminal-only confirmation refusal without Start.
        assert_eq!(
            output.status.code(),
            Some(if json { 0 } else { 1 }),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let note = "The spool \"Black PLA\" has about 180 g left.";
        if json {
            let job: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(job["estimate"]["note"].as_str().unwrap().contains(note));
        } else {
            assert!(String::from_utf8_lossy(&output.stderr).contains(note));
        }
    }
}

#[tokio::test]
async fn spools_pending_execution_survives_a_restart_before_accounting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(TestClock::default());
    let spool = add(root, "PLA", 1000).await;
    load(root, &spool, 0).await;
    let raw = Arc::new(Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap());
    let safety = Safety::new(raw.clone())
        .with_history(root.into())
        .with_store(root.join("safety.json"));
    let id = prepare(root, &safety, Some("20"), "PLA").await;
    safety.clear("demo").await.unwrap();
    safety.start(&id).await.unwrap();
    safety.flush_history().await;
    raw.persist_jobs(&root.join("jobs.json")).await.unwrap();
    safety.save(&root.join("safety.json")).await.unwrap();
    drop(safety);
    drop(raw);
    clock.0.store(101, Ordering::SeqCst);
    let backend = Arc::new(Simulated::new(toml::from_str(CONFIG).unwrap(), clock).unwrap());
    backend.restore_jobs(&root.join("jobs.json")).await.unwrap();
    let restored = Safety::new(backend).with_history(root.into());
    restored.restore(&root.join("safety.json")).await.unwrap();
    restored.poll_history(true).await.unwrap();
    restored.flush_history().await;
    assert_eq!(
        spools::change(root, Change::List).await.unwrap().spools[0].left_tenths,
        800
    );
    restored.poll_history(false).await.unwrap();
    assert_eq!(
        spools::change(root, Change::List).await.unwrap().spools[0].left_tenths,
        800
    );
}
#[cfg(unix)]
#[tokio::test]
async fn spools_held_storage_lock_does_not_delay_stop_or_cancel() {
    for cancel in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (app, safety) = farm(root, Arc::default());
        let spool = add(root, "PLA", 1000).await;
        load(root, &spool, 0).await;
        let id = prepare(root, &safety, Some("50"), "PLA").await;
        safety.clear("demo").await.unwrap();
        safety.start(&id).await.unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("spools.lock"))
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
        let data = root.to_owned();
        let changing = tokio::spawn(async move {
            spools::change(
                &data,
                Change::Set {
                    id: spool,
                    left: 500,
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        tokio::time::timeout(Duration::from_secs(1), async {
            let action = if cancel { "cancel" } else { "stop" };
            let mut body = json!({"action":action,"printer":"demo"});
            if cancel {
                body["job"] = json!(id);
            }
            let (status, c) = request(&app, "POST", "/api/v1/confirmations", body).await;
            assert_eq!(status, StatusCode::CREATED, "{c}");
            let path = if cancel {
                format!("/api/v1/jobs/{id}/cancel")
            } else {
                "/api/v1/printers/demo/stop".into()
            };
            let (status, reply) =
                request(&app, "POST", &path, json!({"confirmation":c["id"]})).await;
            assert_eq!(status, StatusCode::OK, "{reply}");
        })
        .await
        .unwrap();
        drop(held);
        let _ = changing.await.unwrap();
    }
}

#[tokio::test]
async fn spools_unused_tracking_creates_no_storage_files() {
    let dir = tempfile::tempdir().unwrap();
    assert!(spools::change(dir.path(), Change::List)
        .await
        .unwrap()
        .spools
        .is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
