//! Snapmaker U1 toolhead policy exercised only against test-owned loopback servers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::unreachable)]
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/moonraker.rs"]
mod fake;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;
use axum::{body::Body, http::StatusCode, Router};
use dutchman_print::{
    backend::{Backend, JobState, Options, PrinterState},
    moonraker::Client,
    printers::Printers,
    safety::Safety,
};
use fake::Fake;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const SECOND_TOOL: &str = "; nozzle_diameter = 0.4,0.4,0.6,0.4\nT1\nG1 X0\n";

fn input(dir: &Path, gcode: &str) -> PathBuf {
    std::fs::write(dir.join("output.gcode"), gcode).unwrap();
    slicer_fixture::input(dir, |input| {
        vec![
            "--export-gcode".into(),
            "--no-binary-gcode".into(),
            format!(
                "--output={}",
                input.parent().unwrap().join("sliced.gcode").display()
            ),
            "--printer-profile=Machine".into(),
            "--print-profile=Draft".into(),
            "--material-profile=PLA".into(),
            input.display().to_string(),
        ]
    })
}
async fn u1() -> Fake {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.toolheads = 4;
        m.settings = json!({"mcu":{"serial":"synthetic"},
            "extruder":{"nozzle_diameter":0.4},"extruder1":{"nozzle_diameter":0.4},
            "extruder2":{"nozzle_diameter":0.6},"extruder3":{"nozzle_diameter":0.4}});
    }
    f
}
fn config(f: &Fake) -> dutchman_print::config::Config {
    let mut c = f.config();
    c.printers[0].kind = Some("snapmaker-u1".into());
    c.printers[0].model = "Snapmaker U1".into();
    c
}
async fn error(f: &Fake, gcode: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path(), gcode);
    let b = Printers::new(config(f)).unwrap();
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap_err()
        .to_string()
}

#[tokio::test]
async fn status_reports_the_active_toolhead_and_plain_moonraker_still_refuses_tools() {
    let f = u1().await;
    f.shared.machine.lock().await.active_tool = "extruder2".into();
    let c = Client::new(config(&f).printers.remove(0)).unwrap();
    let live = c.snapshot().await.unwrap();
    assert_eq!(live.printer.state, PrinterState::Idle);
    assert_eq!(live.printer.nozzle_temperature, Some(202.0));
    for tool in ["extruder1", "extruder2", "extruder3"] {
        assert!(live.objects.get(tool).is_some(), "{tool}");
    }
    let info = c.review(&live).await.unwrap();
    assert_eq!(info["info"], json!({"tools":[0.4, 0.4, 0.6, 0.4]}));

    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path(), SECOND_TOOL);
    let plain = Printers::new(f.config()).unwrap();
    assert!(plain
        .prepare("plain", &path, "test", Options::default())
        .await
        .unwrap_err()
        .to_string()
        .contains("slot"));
    let b = Printers::new(config(&f)).unwrap();
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    let path = input(
        dir.path(),
        "; nozzle_diameter = 0.4\n; T2 in a comment\nT3 ; select tool\nM104 T2 S0\nG1 X0\n",
    );
    b.prepare("two", &path, "test", Options::default())
        .await
        .unwrap();
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn sliced_tools_must_exist_match_their_nozzle_and_use_one_material() {
    let f = u1().await;
    for (gcode, expected) in [
        (
            "; nozzle_diameter = 0.4,0.4,0.6,0.4\nT0\nG1 X0\nT1\nG1 X1\n",
            vec!["T0, T1", "material"],
        ),
        (
            "; nozzle_diameter = 0.4,0.4,0.6,0.4\nT5\n",
            vec!["T5", "4 tools"],
        ),
        (
            "; nozzle_diameter = 0.4,0.4,0.4,0.4\nT2\n",
            vec!["T2", "0.6", "0.4"],
        ),
        ("; nozzle_diameter = 0.4\nG1 X0\n", vec!["no tool"]),
        (
            "; nozzle_diameter = 0.4\nT0\nACTIVATE_EXTRUDER EXTRUDER=extruder1\n",
            vec!["ACTIVATE_EXTRUDER"],
        ),
        ("T0\nG1 X0\n", vec!["nozzle"]),
        ("; nozzle_diameter = 0.4,0.4\nT3\n", vec!["T3"]),
        (
            "; nozzle_diameter = 0.4,0.4,0.6,0.4\n; nozzle_diameter = 0.6,0.6,0.6,0.6\nT1\n",
            vec!["disagree"],
        ),
        ("; nozzle_diameter = 0.4,x\nT0\n", vec!["nozzle"]),
    ] {
        let message = error(&f, gcode).await;
        for part in expected {
            assert!(message.contains(part), "{gcode:?}: {message}");
        }
    }
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn unknown_or_incomplete_toolheads_are_refused() {
    for mode in ["gap", "nozzle", "active", "stepper"] {
        let f = u1().await;
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "gap" => {
                    m.settings.as_object_mut().unwrap().remove("extruder1");
                }
                "nozzle" => m.settings["extruder3"] = json!({}),
                "active" => m.active_tool = "extruder7".into(),
                "stepper" => m.settings["extruder_stepper belt"] = json!({}),
                _ => unreachable!(),
            }
        }
        let message = error(&f, SECOND_TOOL).await;
        assert!(
            message.to_lowercase().contains("toolhead"),
            "{mode}: {message}"
        );
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn changed_tools_after_review_block_start() {
    for mode in ["used", "other", "removed"] {
        let f = u1().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path(), SECOND_TOOL);
        let b = Safety::new(Arc::new(Printers::new(config(&f)).unwrap()));
        b.prepare("one", &path, "test", Options::default())
            .await
            .unwrap();
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "used" => m.settings["extruder1"]["nozzle_diameter"] = json!(0.6),
                "other" => m.settings["extruder3"]["nozzle_diameter"] = json!(0.8),
                "removed" => {
                    m.settings.as_object_mut().unwrap().remove("extruder3");
                    m.toolheads = 3;
                }
                _ => unreachable!(),
            }
        }
        let message = b.start("one").await.unwrap_err().to_string();
        if mode == "used" {
            assert!(
                message.contains("T1") && message.contains("0.6") && message.contains("0.4"),
                "{message}"
            );
        }
        assert!(f.commands().await.is_empty(), "{mode}");
        assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
    }
}

#[tokio::test]
async fn controls_and_stop_require_fresh_confirmation() {
    use tower::ServiceExt as _;
    let f = u1().await;
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(Printers::new(config(&f)).unwrap());
    let safety = Safety::new(raw.clone());
    for id in ["one", "two"] {
        let sub = dir.path().join(id);
        std::fs::create_dir(&sub).unwrap();
        safety
            .prepare(id, &input(&sub, SECOND_TOOL), "test", Options::default())
            .await
            .unwrap();
    }
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
    safety
        .save(&settings.storage.data_dir.join("safety.json"))
        .await
        .unwrap();
    let app = dutchman_print::router(raw.clone(), settings);
    for path in [
        "/api/v1/jobs/one/start",
        "/api/v1/jobs/one/cancel",
        "/api/v1/printers/test/pause",
        "/api/v1/printers/test/resume",
        "/api/v1/printers/test/clear",
        "/api/v1/printers/test/stop",
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    api_action(&app, "clear", None, 1).await;
    f.shared.machine.lock().await.settings["extruder1"]["nozzle_diameter"] = json!(0.6);
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    r#"{"action":"start","printer":"test","job":"one"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let message = String::from_utf8_lossy(&bytes);
    assert!(message.contains("T1") && message.contains("0.6") && message.contains("0.4"));
    assert!(f.commands().await.is_empty());
    f.shared.machine.lock().await.settings["extruder1"]["nozzle_diameter"] = json!(0.4);
    api_action(&app, "start", Some("one"), 2).await;
    api_action(&app, "pause", None, 3).await;
    api_action(&app, "resume", None, 4).await;
    let job = api_action(&app, "cancel", Some("one"), 5).await;
    assert_eq!(job["state"], "cancelled");

    api_action(&app, "clear", None, 6).await;
    api_action(&app, "start", Some("two"), 7).await;
    let stopped = api_action(&app, "stop", None, 8).await;
    assert_eq!(stopped["state"], "idle");
    assert_eq!(stopped["needs_clearing"], true);
    assert_eq!(raw.job("two").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![
            "/printer/print/start",
            "/printer/print/pause",
            "/printer/print/resume",
            "/printer/print/cancel",
            "/printer/print/start",
            "/printer/print/cancel"
        ]
    );
    let m = f.shared.machine.lock().await;
    assert!(m.bytes.is_empty());
    let uploads = m
        .records
        .iter()
        .filter(|(_, p, _)| p == "/server/files/upload")
        .map(|(_, _, body)| String::from_utf8_lossy(body).into_owned())
        .collect::<Vec<_>>();
    assert_eq!(uploads.len(), 2);
    assert!(uploads.iter().all(|u| u.contains("\nT1\n")));
}

async fn api_action(app: &Router, action: &str, job: Option<&str>, token: u64) -> Value {
    use tower::ServiceExt as _;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"action":action,"printer":"test","job":job}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        code,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let challenge: Value = serde_json::from_slice(&bytes).unwrap();
    let route = match job {
        Some(job) => format!("/api/v1/jobs/{job}/{action}"),
        None => format!("/api/v1/printers/test/{action}"),
    };
    let request = || {
        axum::http::Request::builder()
            .method("POST")
            .uri(&route)
            .header("Content-Type", "application/json")
            .header("Plugin-Confirmation", format!("{token:064x}"))
            .body(Body::from(
                json!({"confirmation":challenge["id"]}).to_string(),
            ))
            .unwrap()
    };
    let response = app.clone().oneshot(request()).await.unwrap();
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        code,
        if action == "clear" {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::OK
        },
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[test]
fn config_uses_moonraker_validation() {
    let text = "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='snapmaker-u1'\nid='u1'\nname='U1'\nmodel='Snapmaker U1'\nurl='http://127.0.0.1:7125'\nprinter_profile='M'\nprint_profile='D'\nfilament_profile='P'";
    let config: dutchman_print::config::Config = toml::from_str(text).unwrap();
    assert!(Printers::new(config).is_ok());
    for (extra, expected) in [
        ("nozzle_diameter=0.4", "only for Duet"),
        ("username='maker'", "only api_key"),
    ] {
        let config: dutchman_print::config::Config =
            toml::from_str(&text.replace("url=", &format!("{extra}\nurl="))).unwrap();
        assert!(
            Printers::new(config).err().unwrap().contains(expected),
            "{extra}"
        );
    }
}

#[tokio::test]
async fn api_reports_configured_controls() {
    let f = u1().await;
    let (_dir, app) = controls::app(config(&f));
    controls::listed(&app, controls::ALL).await;
}

#[tokio::test]
async fn uncommissioned_resume_is_omitted_and_refused_without_reads() {
    let f = u1().await;
    let mut config = config(&f);
    config.printers[0].resume_commissioned = false;
    let (_dir, app) = controls::app(config);
    controls::unsupported(&app, "test", &["resume"]).await;
    assert!(f.shared.machine.lock().await.records.is_empty());
    controls::listed(&app, &["start", "pause", "cancel", "stop", "clear"]).await;
}

#[tokio::test]
async fn checklist_sends_no_control_or_upload() {
    let f = Fake::new().await;
    let backend = Printers::one_shot(config(&f)).unwrap();
    let report = dutchman_print::check::read(&backend, "test", None)
        .await
        .unwrap();
    assert_eq!(report.reads.len(), 2);
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|(method, _, _)| method == "GET"));
    backend.shutdown().await.unwrap();
}

#[tokio::test]
async fn ipv6_literal_status_read() {
    let Some(listener) = ipv6::listener().await else {
        return;
    };
    let f = Fake::with_listener(listener).await;
    let c = Client::new(config(&f).printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
    c.shutdown().await;
}

#[tokio::test]
async fn stop_overtakes_u1_pause_and_resume_polls() {
    use std::time::Duration;
    use tokio::time::timeout;
    for resume in [false, true] {
        let f = u1().await;
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Safety::new(Arc::new(Printers::new(config(&f)).unwrap())));
        backend
            .prepare(
                "one",
                &input(dir.path(), SECOND_TOOL),
                "test",
                Options::default(),
            )
            .await
            .unwrap();
        backend.clear("test").await.unwrap();
        backend.start("one").await.unwrap();
        if resume {
            backend.pause("test").await.unwrap();
        }
        f.shared.machine.lock().await.hold_controls = true;
        let command = tokio::spawn({
            let backend = backend.clone();
            async move {
                if resume {
                    backend.resume("test").await
                } else {
                    backend.pause("test").await
                }
            }
        });
        timeout(Duration::from_secs(30), f.shared.polled.notified())
            .await
            .unwrap();
        assert!(!command.is_finished());
        let live = backend.printer("test").await.unwrap();
        assert_eq!(
            timeout(
                Duration::from_secs(30),
                backend.stop(
                    "test",
                    live.job_id.as_deref().unwrap(),
                    live.job_name.as_deref().unwrap(),
                    live.job_path.as_deref(),
                )
            )
            .await
            .unwrap()
            .unwrap()
            .state,
            PrinterState::Idle
        );
        assert_eq!(
            timeout(Duration::from_secs(30), command)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        let commands = f.commands().await;
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/start")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/pause")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/resume")
                .count(),
            usize::from(resume)
        );
    }
}

#[tokio::test]
async fn stop_precedes_held_u1_start_pause_and_resume_replies() {
    use std::time::Duration;
    use tokio::time::timeout;
    for operation in ["start", "pause", "resume"] {
        let f = u1().await;
        let dir = tempfile::tempdir().unwrap();
        let b = Arc::new(Safety::new(Arc::new(Printers::new(config(&f)).unwrap())));
        b.prepare(
            "one",
            &input(dir.path(), SECOND_TOOL),
            "test",
            Options::default(),
        )
        .await
        .unwrap();
        b.clear("test").await.unwrap();
        if operation != "start" {
            b.start("one").await.unwrap();
        }
        if operation == "resume" {
            b.pause("test").await.unwrap();
        }
        f.shared.machine.lock().await.hold_reply = Some(format!("/printer/print/{operation}"));
        let held = tokio::spawn({
            let b = b.clone();
            async move {
                match operation {
                    "start" => b.start("one").await,
                    "pause" => b.pause("test").await,
                    _ => b.resume("test").await,
                }
            }
        });
        timeout(Duration::from_secs(30), f.shared.entered.notified())
            .await
            .unwrap();
        assert!(!held.is_finished());
        let live = b.printer("test").await.unwrap();
        timeout(
            Duration::from_secs(30),
            b.stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|c| c.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
        assert!(!held.is_finished());
        f.shared.release.notify_one();
        assert_eq!(
            timeout(Duration::from_secs(30), held)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
        let commands = f.commands().await;
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/start")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/pause")
                .count(),
            usize::from(operation != "start")
        );
        assert_eq!(
            commands
                .iter()
                .filter(|c| c.as_str() == "/printer/print/resume")
                .count(),
            usize::from(operation == "resume")
        );
    }
}

#[tokio::test]
async fn optional_status_leaves_never_hide_a_printing_printer() {
    let f = u1().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "printing".into();
        m.name = "external.gcode".into();
    }
    for (pointer, field) in [
        ("/status/extruder/temperature", "nozzle_temperature"),
        ("/status/heater_bed/temperature", "bed_temperature"),
        ("/status/print_stats/filename", "job_name"),
    ] {
        for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
            f.shared.machine.lock().await.optional = Some((pointer.into(), replacement));
            controls::optional_list(config(&f), field).await;
        }
    }
}

#[tokio::test]
async fn optional_progress_uses_the_documented_fallback() {
    let f = u1().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "printing".into();
        m.name = "external.gcode".into();
    }
    for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
        f.shared.machine.lock().await.optional =
            Some(("/status/display_status/progress".into(), replacement));
        let backend = Printers::new(config(&f)).unwrap();
        let printers = backend.printers().await.unwrap();
        assert_eq!(printers.len(), 1);
        assert_eq!(printers[0].state, PrinterState::Printing);
        assert_eq!(printers[0].progress, Some(0.25));
        assert!(printers[0].controls.iter().any(|c| c == "stop"));
    }
}

#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let f = u1().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.name = "external.gcode".into();
            m.id = Some("E123".into());
            m.state = "printing".into();
            m.history_state = "in_progress".into();
        }
        let (dir, app) = controls::stop_app(config(&f), file);
        controls::confirmed_stop(&app, "test").await;
        assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
        controls::unchanged(dir.path(), file);
    }
}

#[tokio::test]
async fn printer_stop_matches_history_execution_and_filename() {
    let f = u1().await;
    let b = Safety::new(Arc::new(Printers::new(config(&f)).unwrap()));
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "external.gcode".into();
        m.id = Some("E123".into());
        m.state = "printing".into();
        m.history_state = "in_progress".into();
    }
    let live = b.printer("test").await.unwrap();
    for (id, name) in [
        ("old-execution", live.job_name.as_deref().unwrap()),
        (live.job_id.as_deref().unwrap(), "other.gcode"),
    ] {
        assert!(b.stop("test", id, name, None).await.is_err());
        assert!(f.commands().await.is_empty());
    }
    let stopped = b
        .stop(
            "test",
            live.job_id.as_deref().unwrap(),
            live.job_name.as_deref().unwrap(),
            live.job_path.as_deref(),
        )
        .await
        .unwrap();
    assert_eq!(stopped.state, PrinterState::Idle);
    assert_eq!(stopped.needs_clearing, Some(true));
    assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(method, _, _)| method == "DELETE"));
}

#[path = "helpers/cura.rs"]
mod cura;

#[tokio::test]
async fn cura_job_starts_only_while_its_files_are_unchanged() {
    let f = u1().await;
    let dir = tempfile::tempdir().unwrap();
    let b = cura::ready(config(&f), dir.path()).await;
    assert!(f.commands().await.is_empty());
    cura::start(&b).await;
    assert_eq!(f.commands().await.len(), 1);
    // Cancel must go out even when the Cura files are gone.
    std::fs::remove_file(dir.path().join("quality.json")).unwrap();
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
}

#[path = "helpers/sliced.rs"]
mod sliced;

#[tokio::test]
async fn sliced_gcode_starts_and_stops_without_a_slicer() {
    let f = u1().await;
    let started = sliced::start(config(&f)).await;
    let sent = f.commands().await.len();
    assert!(sent > 0);
    sliced::stop(&started).await;
    assert!(f.commands().await.len() > sent);
}

#[tokio::test]
async fn sliced_gcode_must_select_one_installed_tool() {
    for (gcode, message) in [
        (sliced::GCODE.replace("T0\n", ""), "selects no tool"),
        (sliced::GCODE.replace("T0\n", "T7\n"), "selects T7"),
        (
            sliced::GCODE.replace("T0\n", "T0\nT1\n"),
            "uses tools T0, T1",
        ),
        (sliced::GCODE.replace("T0\n", "T2\n"), "T2 nozzle is 0.6 mm"),
    ] {
        let f = u1().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.gcode");
        std::fs::write(&path, gcode).unwrap();
        let b = Printers::new(config(&f)).unwrap();
        let error = b
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn sliced_gcode_sends_the_bytes_that_were_checked() {
    let f = u1().await;
    sliced::sends_the_checked_bytes(config(&f), "/server/files/metadata").await;
}

/// A file that Print sliced itself is compared with the build volume as well.
#[tokio::test]
async fn a_fresh_slice_outside_the_build_volume_is_refused() {
    let f = u1().await;
    for (x, fits) in [(100, true), (400, false)] {
        let gcode = format!(
            "; nozzle_diameter = 0.4,0.4,0.6,0.4\nT1\nG28\nG90\nM83\nG1 X5 Y5 Z5\nG1 X{x} E3\n; objects_info = {{\"objects\":[{{}}]}}\n"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path(), &gcode);
        let mut config = config(&f);
        config.printers[0].build_volume = Some(vec![270.0, 270.0, 270.0]);
        let printers = Printers::new(config).unwrap();
        let prepared = printers
            .prepare("one", &path, "test", Options::default())
            .await;
        if fits {
            let note = prepared.unwrap().note.unwrap();
            assert!(note.starts_with("Its extruding moves fit"), "{note}");
        } else {
            let error = prepared.unwrap_err().to_string();
            assert!(
                error.starts_with("Line 7 of the G-code extrudes at X 400 mm"),
                "{error}"
            );
            assert!(printers.job("one").await.is_err());
        }
    }
}

#[path = "helpers/twin.rs"]
mod twin;

#[tokio::test]
async fn an_identical_twin_starts_a_shared_file_only_on_dispatch() {
    let (a, b) = (u1().await, u1().await);
    let offered = twin::offer(twin::pair(config(&a), config(&b))).await;
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
    offered.dispatch().await;
    assert!(a.commands().await.is_empty());
    assert!(!b.commands().await.is_empty());
}
