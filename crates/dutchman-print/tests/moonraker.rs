//! Moonraker control policy exercised only against test-owned loopback servers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::unreachable)]
#[path = "helpers/frozen_time.rs"]
mod frozen_time;

#[path = "helpers/concurrent.rs"]
mod concurrent;
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/moonraker.rs"]
mod fake;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;
#[path = "helpers/synthetic_server.rs"]
mod synthetic_server;

use axum::{body::Body, http::StatusCode, Router};
use dutchman_print::{
    backend::{Backend, Error, JobState, Options, PrinterState},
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
fn input(dir: &Path) -> PathBuf {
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
async fn backend(f: &Fake, dir: &Path) -> Arc<Safety> {
    let path = input(dir);
    let b = Arc::new(Safety::new(Arc::new(Printers::new(f.config()).unwrap())));
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    b
}
#[tokio::test]
async fn mapping_klippy_states_auth_and_optional_telemetry() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    for (state, expected) in [
        ("standby", PrinterState::Idle),
        ("printing", PrinterState::Printing),
        ("paused", PrinterState::Paused),
        ("complete", PrinterState::Idle),
        ("cancelled", PrinterState::Idle),
        ("error", PrinterState::Error),
        ("future", PrinterState::Error),
    ] {
        f.shared.machine.lock().await.state = state.into();
        assert_eq!(
            c.snapshot().await.unwrap().printer.state,
            expected,
            "{state}"
        );
    }
    for (klippy, expected) in [
        ("startup", PrinterState::Busy),
        ("shutdown", PrinterState::Error),
        ("error", PrinterState::Error),
        ("disconnected", PrinterState::Offline),
        ("future", PrinterState::Error),
    ] {
        f.shared.machine.lock().await.klippy = klippy.into();
        assert_eq!(
            c.snapshot().await.unwrap().printer.state,
            expected,
            "{klippy}"
        );
    }
    {
        let mut m = f.shared.machine.lock().await;
        m.klippy = "ready".into();
        m.state = "printing".into();
    }
    let p = c.snapshot().await.unwrap().printer;
    assert_eq!(p.progress, Some(0.25));
    assert_eq!(p.seconds_left, None);
    assert_eq!(p.nozzle_temperature, Some(201.5));
    assert_eq!(p.bed_temperature, Some(59.0));
    f.shared.machine.lock().await.progress = Value::Null;
    assert_eq!(c.snapshot().await.unwrap().printer.progress, None);
    f.shared.machine.lock().await.auth = true;
    assert!(matches!(c.snapshot().await, Err(Error::Authentication)));
    let public =
        serde_json::to_string(&Printers::new(f.config()).unwrap().printers().await.unwrap())
            .unwrap();
    assert!(!public.contains("secret") && !public.contains(&f.url));
    assert!(public.contains("Authentication failed"));
}
#[tokio::test]
async fn stage_start_control_finish_and_clearance() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    let refused = b.start("one").await.unwrap_err().to_string();
    assert!(
        refused.contains("Bed clearance needs acknowledgement"),
        "{refused}"
    );
    b.clear("test").await.unwrap();
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert!(b.pause("test").await.is_err());
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "complete".into();
        m.history_state = "completed".into();
    }
    assert_eq!(b.job("one").await.unwrap().state, JobState::Done);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    b.clear("test").await.unwrap();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    let m = f.shared.machine.lock().await;
    let upload = m
        .records
        .iter()
        .position(|(_, p, _)| p == "/server/files/upload")
        .unwrap();
    let start = m
        .records
        .iter()
        .position(|(_, p, _)| p == "/printer/print/start")
        .unwrap();
    assert!(m.records[..upload]
        .iter()
        .any(|(_, p, _)| p == "/printer/objects/query"));
    assert!(m.records[upload + 1..start]
        .iter()
        .any(|(_, p, _)| p == "/server/files/metadata"));
}
#[tokio::test]
async fn unsafe_start_cases_send_no_start() {
    // Independent fixtures overlap reconciliation waits, with at most four slicers.
    let mut cases = tokio::task::JoinSet::new();
    for mode in [
        "size",
        "incomplete",
        "queued",
        "input",
        "output",
        "identity",
        "firmware",
        "controller_firmware",
        "nozzle",
        "volume",
        "material",
        "macros",
        "shutdown",
        "disconnected",
        "webhooks",
        "unknown",
        "contradictory",
        "missing",
        "partial",
    ] {
        if cases.len() == 4 {
            cases.join_next().await.unwrap().unwrap();
        }
        cases.spawn(async move {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let b = backend(&f, dir.path()).await;
            b.clear("test").await.unwrap();
            {
                let mut m = f.shared.machine.lock().await;
                match mode {
                    "size" => m.bad_size = true,
                    "incomplete" => m.incomplete = true,
                    "queued" => m.queued = true,
                    "input" => std::fs::write(dir.path().join("input.3mf"), b"changed").unwrap(),
                    "output" => std::fs::write(dir.path().join("sliced.gcode"), b"G28\n").unwrap(),
                    "identity" => m.identity = "changed".into(),
                    "firmware" => m.firmware = "changed".into(),
                    "controller_firmware" => m.mcu_version = "changed".into(),
                    "nozzle" => m.settings["extruder"]["nozzle_diameter"] = json!(0.6),
                    "volume" => m.settings["stepper_x"] = json!({"position_max":200}),
                    "material" => m.settings["extruder1"] = json!({"nozzle_diameter":0.4}),
                    "macros" => {
                        m.config["gcode_macro RESUME"] = json!({"gcode":"synthetic changed macro"})
                    }
                    "shutdown" => m.klippy = "shutdown".into(),
                    "disconnected" => m.connected = false,
                    "webhooks" => m.webhook = "shutdown".into(),
                    "unknown" => m.state = "future".into(),
                    "contradictory" => m.active = Some(true),
                    "missing" => m.missing = true,
                    "partial" => m.partial = true,
                    _ => unreachable!(),
                }
            }
            assert!(b.start("one").await.is_err(), "{mode}");
            assert!(f.commands().await.is_empty(), "{mode}");
        });
    }
    while let Some(case) = cases.join_next().await {
        case.unwrap();
    }
}
#[tokio::test]
async fn lost_reply_and_replacement_execution_are_never_retried_or_controlled() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("The reply to Start was lost."));
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    b.pause("test").await.unwrap();
    f.shared.machine.lock().await.id = Some("000002".into());
    assert!(b.resume("test").await.is_err());
    f.shared.machine.lock().await.state = "complete".into();
    f.shared.machine.lock().await.history_state = "completed".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Paused);
    assert!(b.cancel("one").await.is_err());
    // A read cannot tie the replacement execution to this job, so it stays as it was.
    assert_eq!(b.job("one").await.unwrap().state, JobState::Paused);
    assert_eq!(
        f.commands().await,
        vec!["/printer/print/start", "/printer/print/pause"]
    );
}
#[tokio::test]
async fn stop_during_upload_or_start_cancels_only_the_live_job() {
    for path in ["/server/files/upload", "/printer/print/start"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.block = Some(path.into());
        let start = tokio::spawn({
            let b = b.clone();
            async move { b.start("one").await }
        });
        f.shared.entered.notified().await;
        let cancel = tokio::spawn({
            let b = b.clone();
            async move { b.cancel("one").await }
        });
        tokio::task::yield_now().await;
        f.shared.release.notify_one();
        assert_eq!(start.await.unwrap().unwrap().state, JobState::Cancelled);
        assert_eq!(cancel.await.unwrap().unwrap().state, JobState::Cancelled);
        assert_eq!(
            f.commands().await,
            vec!["/printer/print/start", "/printer/print/cancel"]
        );
        assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    }
}
#[tokio::test]
async fn resume_requires_commissioning_unchanged_macros_and_complete_fresh_snapshot() {
    for mode in ["commissioning", "macros", "partial", "shutdown"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        let mut config = f.config();
        if mode == "commissioning" {
            config.printers[0].resume_commissioned = false;
        }
        let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
        b.prepare("one", &path, "test", Options::default())
            .await
            .unwrap();
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        b.pause("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "macros" => m.config["changed"] = json!(true),
                "partial" => m.partial = true,
                "shutdown" => m.webhook = "shutdown".into(),
                _ => {}
            }
        }
        assert!(b.resume("test").await.is_err(), "{mode}");
        assert_eq!(f.commands().await.len(), 2);
    }
}
#[tokio::test]
async fn job_outcomes_are_distinct_and_idle_is_not_success() {
    for (state, history, expected) in [
        ("complete", "completed", JobState::Done),
        ("cancelled", "cancelled", JobState::Cancelled),
        ("error", "error", JobState::Failed),
        ("standby", "in_progress", JobState::Printing),
        ("complete", "in_progress", JobState::Printing),
    ] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            m.state = state.into();
            m.history_state = history.into();
        }
        assert_eq!(b.job("one").await.unwrap().state, expected);
        assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
        if expected != JobState::Printing {
            if state == "error" {
                f.shared.machine.lock().await.state = "standby".into();
                assert_eq!(b.job("one").await.unwrap().state, expected);
            }
            // A status read never deletes printer files; forgetting the finished job does.
            let deletes = |m: &fake::Machine| {
                m.records
                    .iter()
                    .filter(|(method, path, _)| {
                        method == "DELETE" && path.starts_with("/server/files/gcodes/dutchman-")
                    })
                    .count()
            };
            {
                let m = f.shared.machine.lock().await;
                assert!(!m.bytes.is_empty());
                assert_eq!(deletes(&m), 0);
            }
            b.forget("one").await.unwrap();
            let m = f.shared.machine.lock().await;
            assert!(m.bytes.is_empty());
            assert_eq!(deletes(&m), 1);
        } else {
            assert!(!f.shared.machine.lock().await.bytes.is_empty());
        }
    }
}
#[tokio::test]
async fn start_conflict_and_stale_history_never_prove_a_new_execution() {
    for lost in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            m.conflict = !lost;
            m.stale_history = lost;
        }
        assert!(b.start("one").await.is_err());
        assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
        assert!(b.start("one").await.is_err());
        assert_eq!(f.commands().await.len(), 1);
    }
}
#[tokio::test]
async fn trusted_clients_may_omit_api_key_and_bad_telemetry_is_bounded() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.require_key = false;
    let mut config = f.config();
    config.printers[0].api_key = None;
    let c = Client::new(config.printers.remove(0)).unwrap();
    assert_eq!(
        c.snapshot().await.unwrap().printer.state,
        PrinterState::Idle
    );
    f.shared.machine.lock().await.oversized = true;
    assert!(c.snapshot().await.is_err());
    f.shared.machine.lock().await.oversized = false;
    f.shared.machine.lock().await.slow = true;
    let begin = std::time::Instant::now();
    assert!(c.snapshot().await.is_err());
    assert!(begin.elapsed().as_secs() < 10);
}
#[test]
fn config_validates_urls_and_credentials_without_echoing_secrets() {
    let mut p = dutchman_print::config::Printer::default();
    for url in ["http://127.0.0.1:7125", "https://127.0.0.1/proxy/path/"] {
        p.url = Some(url.into());
        assert!(dutchman_print::moonraker::validate(&p).is_ok());
    }
    for url in [
        "file:///secret",
        "http://maker:secret@127.0.0.1",
        "http://127.0.0.1/?secret",
        "https://127.0.0.1/../secret",
        "https://127.0.0.1/%2fsecret",
        "http://127.0.0.1:0",
    ] {
        p.url = Some(url.into());
        assert!(!dutchman_print::moonraker::validate(&p)
            .unwrap_err()
            .contains("secret"));
    }
    p.url = Some("https://127.0.0.1".into());
    p.api_key = Some("bad\nsecret".into());
    assert!(dutchman_print::moonraker::validate(&p).is_err());
}
#[tokio::test]
async fn untrusted_tls_identity_never_receives_credentials() {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    for _ in 0..2 {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())),
        )
        .unwrap();
        let listener = synthetic_server::listen().await;
        let url = format!(
            "https://127.0.0.1:{}",
            listener.local_addr().unwrap().port()
        );
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config))
                .accept(socket)
                .await;
            assert!(tls.is_err());
        });
        let p = dutchman_print::config::Printer {
            url: Some(url),
            api_key: Some("secret".into()),
            ..Default::default()
        };
        assert!(Client::new(p).unwrap().snapshot().await.is_err());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn api_actions_require_fresh_confirmation_before_commands() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(Printers::new(f.config()).unwrap());
    let safety = Safety::new(raw.clone());
    safety
        .prepare("one", &input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
    safety
        .save(&settings.storage.data_dir.join("safety.json"))
        .await
        .unwrap();
    let app = dutchman_print::router(raw, settings);
    for path in [
        "/api/v1/jobs/one/start",
        "/api/v1/jobs/one/cancel",
        "/api/v1/printers/test/pause",
        "/api/v1/printers/test/resume",
        "/api/v1/printers/test/clear",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let challenge = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"action":"clear","printer":"test"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(challenge.status(), StatusCode::CREATED);
    let challenge: Value = serde_json::from_slice(
        &axum::body::to_bytes(challenge.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    let token = "a".repeat(64);
    for expected in [StatusCode::NO_CONTENT, StatusCode::CONFLICT] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/api/v1/printers/test/clear?confirmation={}",
                        challenge["id"].as_str().unwrap()
                    ))
                    .header("Plugin-Confirmation", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    f.shared.machine.lock().await.settings["extruder"]["nozzle_diameter"] = json!(0.6);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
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
    assert!(message.contains("0.4") && message.contains("0.6"));
    assert!(f.commands().await.is_empty());
    f.shared.machine.lock().await.settings["extruder"]["nozzle_diameter"] = json!(0.4);
    api_action(&app, "start", Some("one"), 2).await;
    api_action(&app, "pause", None, 3).await;
    api_action(&app, "resume", None, 4).await;
    api_action(&app, "cancel", Some("one"), 5).await;
    assert_eq!(f.commands().await.len(), 4);
}
#[tokio::test]
async fn restart_preserves_uncertain_attempt_and_requires_new_bed_clearance() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let state = dir.path().join("jobs.json");
    let safety = dir.path().join("safety.json");
    let raw = Arc::new(Printers::new(f.config()).unwrap().with_store(state.clone()));
    let b = Safety::new(raw).with_store(safety.clone());
    b.prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert!(b.start("one").await.is_err());
    let raw = Arc::new(Printers::new(f.config()).unwrap());
    raw.restore(&state).await.unwrap();
    let b = Safety::new(raw);
    b.restore(&safety).await.unwrap();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(f.commands().await.len(), 1);
    for file in [&state, &safety] {
        let value = std::fs::read_to_string(file).unwrap();
        assert!(!value.contains("secret") && !value.contains(&f.url));
    }
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
}
#[tokio::test]
async fn profile_mismatches_unresolved_slots_and_binary_gcode_are_refused() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let b = Printers::new(f.config()).unwrap();
    for options in [
        Options {
            printer_profile: Some("Other model volume or plate".into()),
            ..Default::default()
        },
        Options {
            print_profile: Some("Other tooling".into()),
            ..Default::default()
        },
        Options {
            filament_profile: Some("Other material".into()),
            ..Default::default()
        },
    ] {
        assert!(b.prepare("other", &input, "test", options).await.is_err());
    }
    f.shared.machine.lock().await.settings["extruder1"] = json!({"nozzle_diameter":0.4});
    assert!(b
        .prepare("other", &input, "test", Options::default())
        .await
        .unwrap_err()
        .to_string()
        .contains("slot"));
    f.shared
        .machine
        .lock()
        .await
        .settings
        .as_object_mut()
        .unwrap()
        .remove("extruder1");
    std::fs::write(dir.path().join("mode"), b"binary").unwrap();
    assert!(b
        .prepare("other", &input, "test", Options::default())
        .await
        .is_err());
    assert!(f.commands().await.is_empty());
}
#[tokio::test]
async fn changed_configured_model_and_profiles_require_new_review() {
    for field in ["model", "printer", "print", "material"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let input = input(dir.path());
        let b = Printers::new(f.config()).unwrap();
        b.prepare("one", &input, "test", Options::default())
            .await
            .unwrap();
        let state = dir.path().join("jobs.json");
        b.save(&state).await.unwrap();
        let mut config = f.config();
        let p = &mut config.printers[0];
        match field {
            "model" => p.model = "changed".into(),
            "printer" => p.printer_profile = Some("changed".into()),
            "print" => p.print_profile = Some("changed".into()),
            _ => p.filament_profile = Some("changed".into()),
        }
        let b = Printers::new(config).unwrap();
        b.restore(&state).await.unwrap();
        assert!(b
            .start("one")
            .await
            .unwrap_err()
            .to_string()
            .contains("profiles changed"));
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn old_history_for_the_staged_filename_cannot_finish_a_new_attempt() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.id = Some("000001".into());
        m.history_state = "completed".into();
        m.stale_history = true;
    }
    b.clear("test").await.unwrap();
    assert!(b.start("one").await.is_err());
    assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
    assert!(b.start("one").await.is_err());
    assert_eq!(f.commands().await.len(), 1);
}
#[tokio::test]
async fn existing_staging_file_is_not_overwritten_and_backend_messages_stay_private() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.name = format!("dutchman-{}.gcode", dutchman_print::safety::hash(b"one"));
    }
    assert!(b.start("one").await.is_err());
    assert!(f.commands().await.is_empty());
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(_, p, _)| p == "/server/files/upload"));
    f.shared.machine.lock().await.state = "error".into();
    let public = serde_json::to_string(&b.printers().await.unwrap()).unwrap();
    assert!(
        !public.contains("secret")
            && !public.contains("private.invalid")
            && !public.contains(&f.url)
    );
}

#[tokio::test]
async fn history_fractions_and_observed_activity_withdraw_clearance() {
    for change in ["history", "filename", "state"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        f.shared.machine.lock().await.id = Some("old".into());
        b.clear("test").await.unwrap();
        assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
        {
            let mut m = f.shared.machine.lock().await;
            match change {
                "history" => m.history_time += 0.125,
                "filename" => m.name = "external.gcode".into(),
                _ => m.state = "complete".into(),
            }
        }
        assert_eq!(
            b.printers().await.unwrap()[0].needs_clearing,
            Some(true),
            "{change}"
        );
    }
}
#[tokio::test]
async fn configured_nozzle_must_match_slicer_and_be_known() {
    for nozzle in [json!(0.6), Value::Null] {
        let f = Fake::new().await;
        f.shared.machine.lock().await.settings["extruder"]["nozzle_diameter"] = nozzle.clone();
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        let b = Printers::new(f.config()).unwrap();
        let error = b
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("nozzle"));
        if nozzle == json!(0.6) {
            assert!(error.contains("0.6") && error.contains("0.4"));
        }
        assert!(f.commands().await.is_empty());
    }
}
#[tokio::test]
async fn failed_and_uncertain_uploads_are_deleted_without_start() {
    for mode in ["lost", "size", "queued"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "lost" => m.upload_lost = true,
                "size" => m.bad_size = true,
                _ => m.queued = true,
            }
        }
        assert!(b.start("one").await.is_err());
        assert!(f.commands().await.is_empty());
        let m = f.shared.machine.lock().await;
        assert!(m.records.iter().any(
            |(method, path, _)| method == "DELETE" && path.starts_with("/server/files/gcodes/")
        ));
        assert!(m.bytes.is_empty());
    }
}
#[tokio::test]
async fn delayed_commands_are_polled_and_sent_once() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.delay_reads = 7;
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![
            "/printer/print/start",
            "/printer/print/pause",
            "/printer/print/resume",
            "/printer/print/cancel"
        ]
    );
}
#[tokio::test]
async fn missing_sliced_nozzle_is_refused() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path());
    std::fs::write(dir.path().join("mode"), "missing").unwrap();
    let b = Printers::new(f.config()).unwrap();
    assert!(b
        .prepare("one", &path, "test", Options::default())
        .await
        .unwrap_err()
        .to_string()
        .contains("nozzle"));
    assert!(f.commands().await.is_empty());
}
#[tokio::test]
async fn background_polling_withdraws_clearance_after_external_history() {
    let f = Fake::new().await;
    let b = Arc::new(
        Safety::new(Arc::new(Printers::new(f.config()).unwrap())).timing(
            Arc::new(dutchman_print::simulated::SystemClock::default()),
            std::time::Duration::from_secs(1),
            std::time::Duration::from_secs(60),
        ),
    );
    b.clear("test").await.unwrap();
    let before = {
        let mut m = f.shared.machine.lock().await;
        m.id = Some("external".into());
        m.records
            .iter()
            .filter(|(_, path, _)| path == "/server/history/list")
            .count()
    };
    b.monitor();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let count = f
                .shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|(_, path, _)| path == "/server/history/list")
                .count();
            if count > before {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(b.printer("test").await.unwrap().needs_clearing, Some(true));
}

async fn api_action(app: &Router, action: &str, job: Option<&str>, token: u64) {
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
}

#[tokio::test]
async fn each_job_change_is_checkpointed_and_restored() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("jobs.json");
    let raw = Arc::new(Printers::new(f.config()).unwrap().with_store(state.clone()));
    let b = Safety::new(raw.clone());
    b.prepare("one", &input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    b.clear("test").await.unwrap();
    for (action, expected) in [
        ("start", JobState::Printing),
        ("pause", JobState::Paused),
        ("resume", JobState::Printing),
        ("cancel", JobState::Cancelled),
    ] {
        match action {
            "start" => b.start("one").await.unwrap(),
            "pause" => b.pause("test").await.unwrap(),
            "resume" => b.resume("test").await.unwrap(),
            _ => b.cancel("one").await.unwrap(),
        };
        let restored = Printers::new(f.config()).unwrap();
        restored.restore(&state).await.unwrap();
        assert_eq!(restored.job("one").await.unwrap().state, expected);
        let stored: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        assert_eq!(
            stored["one"]["job"]["state"],
            serde_json::to_value(expected).unwrap()
        );
    }
    raw.forget("one").await.unwrap();
    let stored: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert!(stored.get("one").is_none());
}

#[tokio::test]
async fn independent_printers_and_stop_during_start_poll() {
    use std::time::Duration;
    use tokio::time::timeout;
    for pending in [false, true] {
        let a = Fake::new().await;
        let b = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        let mut config = a.config();
        let mut other = b.config().printers.remove(0);
        other.id = "other".into();
        config.printers.push(other);
        let backend = Arc::new(Safety::new(Arc::new(Printers::new(config).unwrap())));
        backend
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap();
        backend
            .prepare("two", &path, "other", Options::default())
            .await
            .unwrap();
        backend.clear("other").await.unwrap();
        backend.start("two").await.unwrap();
        backend.clear("test").await.unwrap();
        {
            let mut m = a.shared.machine.lock().await;
            if pending {
                m.hold_start = true;
            } else {
                m.block = Some("/server/files/upload".into());
            }
        }
        let start = tokio::spawn({
            let backend = backend.clone();
            async move { backend.start("one").await }
        });
        timeout(Duration::from_secs(30), async {
            if pending {
                a.shared.polled.notified().await;
            } else {
                a.shared.entered.notified().await;
            }
        })
        .await
        .unwrap();
        assert!(!start.is_finished());
        timeout(Duration::from_secs(30), async {
            assert_eq!(
                backend.printer("other").await.unwrap().state,
                PrinterState::Printing
            );
            assert_eq!(backend.job("two").await.unwrap().state, JobState::Printing);
            backend
                .review_action("cancel", "other", Some("two"))
                .await
                .unwrap();
            let live = backend.printer("other").await.unwrap();
            assert_eq!(
                backend
                    .stop(
                        "other",
                        live.job_id.as_deref().unwrap(),
                        live.job_name.as_deref().unwrap(),
                        live.job_path.as_deref()
                    )
                    .await
                    .unwrap()
                    .state,
                PrinterState::Idle
            );
            assert_eq!(backend.job("two").await.unwrap().state, JobState::Cancelled);
        })
        .await
        .unwrap();
        if pending {
            assert_eq!(
                timeout(Duration::from_secs(30), backend.cancel("one"))
                    .await
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Cancelled
            );
            assert_eq!(
                timeout(Duration::from_secs(30), start)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Cancelled
            );
            assert_eq!(backend.job("one").await.unwrap().state, JobState::Cancelled);
        } else {
            a.shared.release.notify_one();
            assert_eq!(
                timeout(Duration::from_secs(30), start)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Printing
            );
        }
    }
}

#[tokio::test]
async fn stop_overtakes_pause_and_resume_polls() {
    use std::time::Duration;
    use tokio::time::timeout;
    for resume in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let backend = backend(&f, dir.path()).await;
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
    }
}

#[tokio::test]
async fn printer_stop_external_history_execution_leaves_its_file() {
    let f = Fake::new().await;
    let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "external.gcode".into();
        m.id = Some("E123".into());
        m.state = "printing".into();
        m.history_state = "in_progress".into();
    }
    let live = b.printer("test").await.unwrap();
    assert!(b
        .stop(
            "test",
            "old-execution",
            live.job_name.as_deref().unwrap(),
            None
        )
        .await
        .is_err());
    assert!(f.commands().await.is_empty());
    let p = b
        .stop(
            "test",
            live.job_id.as_deref().unwrap(),
            live.job_name.as_deref().unwrap(),
            live.job_path.as_deref(),
        )
        .await
        .unwrap();
    assert_eq!(p.state, PrinterState::Idle);
    assert_eq!(p.needs_clearing, Some(true));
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

#[tokio::test]
async fn uploaded_ready_file_is_cleaned_on_cancel_or_forget() {
    for forget in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.block = Some("/server/files/upload".into());
        let start = tokio::spawn({
            let b = b.clone();
            async move { b.start("one").await }
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            f.shared.entered.notified(),
        )
        .await
        .unwrap();
        f.shared.machine.lock().await.settings["extruder"]["nozzle_diameter"] = json!(0.6);
        f.shared.release.notify_one();
        assert!(start.await.unwrap().is_err());
        assert!(!f.shared.machine.lock().await.name.is_empty());
        assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
        if forget {
            b.forget("one").await.unwrap();
        } else {
            assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
        }
        let m = f.shared.machine.lock().await;
        assert!(m.name.is_empty());
        assert_eq!(
            m.records
                .iter()
                .filter(|(method, path, _)| method == "DELETE"
                    && path.starts_with("/server/files/gcodes/dutchman-"))
                .count(),
            1
        );
        drop(m);
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn api_reports_configured_controls() {
    let f = Fake::new().await;
    let (_dir, app) = controls::app(f.config());
    controls::listed(&app, controls::ALL).await;
}

#[tokio::test]
async fn uncommissioned_resume_is_omitted_and_refused_without_reads() {
    let f = Fake::new().await;
    let mut config = f.config();
    config.printers[0].resume_commissioned = false;
    let (_dir, app) = controls::app(config);
    controls::unsupported(&app, "test", &["resume"]).await;
    assert!(f.shared.machine.lock().await.records.is_empty());
    controls::listed(&app, &["start", "pause", "cancel", "stop", "clear"]).await;
}

async fn until(mut condition: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !condition().await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn websocket_baseline(f: &Fake, c: &Client) {
    // A delta observable only through the socket proves the baseline was installed.
    until(async || !f.shared.machine.lock().await.subscriptions.is_empty()).await;
    f.shared.ws_messages.send(json!({"jsonrpc":"2.0","method":"notify_status_update","params":[{"heater_bed":{"temperature":61}},2]})).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.bed_temperature == Some(61.0))
    })
    .await;
}

#[tokio::test]
async fn websocket_baseline_deltas_ignore_unsubscribed_and_keep_http_commands() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.websocket = true;
        m.state = "printing".into();
    }
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    assert_eq!(f.shared.machine.lock().await.ws_connections, 0);
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    {
        let mut m = f.shared.machine.lock().await;
        assert_eq!(m.ws_connections, 1);
        let subscribe = &m.subscriptions[0];
        assert_eq!(subscribe["method"], "printer.objects.subscribe");
        assert_eq!(
            subscribe["params"]["objects"].get("extruder"),
            Some(&Value::Null)
        );
        assert_eq!(
            subscribe["params"]["objects"].as_object().unwrap().len(),
            10
        );
        assert!(subscribe["params"]["objects"].get("extruder1").is_none());
        m.records.clear();
    }
    f.shared.ws_messages.send(json!({"method":"notify_status_update","params":[{"display_status":{"progress":0.75},"extruder1":{"temperature":999},"heater_bed":{"temperature":62}},3]})).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.progress == Some(0.75))
    })
    .await;
    let s = c.snapshot().await.unwrap();
    assert_eq!(s.printer.state, PrinterState::Printing);
    assert_eq!(s.printer.nozzle_temperature, Some(201.5));
    assert_eq!(s.printer.bed_temperature, Some(62.0));
    assert!(s.objects.get("extruder1").is_none());
    for _ in 0..3 {
        c.snapshot().await.unwrap();
    }
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(_, path, _)| matches!(
            path.as_str(),
            "/server/info" | "/printer/objects/list" | "/printer/objects/query"
        )));
    c.command("/printer/print/pause").await.unwrap();
    assert_eq!(f.commands().await, vec!["/printer/print/pause"]);
    c.shutdown().await;
    until(async || f.shared.machine.lock().await.ws_closed == 1).await;
    assert!(c.snapshot().await.is_err());
    assert_eq!(f.shared.machine.lock().await.ws_connections, 1);
}

#[tokio::test]
async fn websocket_drop_falls_back_until_reconnected_baseline() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.websocket = true;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    {
        let mut m = f.shared.machine.lock().await;
        m.hold_baseline = true;
        m.state = "paused".into();
        m.records.clear();
    }
    f.shared.ws_messages.send(json!("drop")).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.state == PrinterState::Paused)
    })
    .await;
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(_, path, _)| path == "/printer/objects/query"));
    until(async || f.shared.machine.lock().await.subscriptions.len() == 2).await;
    assert_eq!(
        c.snapshot().await.unwrap().printer.state,
        PrinterState::Paused
    );
    f.shared.baseline_release.notify_one();
    f.shared
        .ws_messages
        .send(
            json!({"method":"notify_status_update","params":[{"heater_bed":{"temperature":61}},4]}),
        )
        .unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.bed_temperature == Some(61.0))
    })
    .await;
    f.shared.machine.lock().await.records.clear();
    assert_eq!(
        c.snapshot().await.unwrap().printer.state,
        PrinterState::Paused
    );
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(_, path, _)| path == "/printer/objects/query"));
    c.shutdown().await;
}

#[tokio::test]
async fn websocket_klippy_faults_require_a_new_baseline() {
    for notification in ["notify_klippy_shutdown", "notify_klippy_disconnected"] {
        let f = Fake::new().await;
        f.shared.machine.lock().await.websocket = true;
        let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
        b.printer("test").await.unwrap();
        until(async || !f.shared.machine.lock().await.subscriptions.is_empty()).await;
        f.shared
            .ws_messages
            .send(json!({"method":notification,"params":[]}))
            .unwrap();
        until(async || b.printer("test").await.unwrap().state == PrinterState::Offline).await;
        assert!(b.clear("test").await.is_err());
        assert!(f.commands().await.is_empty());
        until(async || f.shared.machine.lock().await.subscriptions.len() == 2).await;
        until(async || b.printer("test").await.unwrap().state == PrinterState::Idle).await;
        b.shutdown().await.unwrap();
        until(async || f.shared.machine.lock().await.ws_closed == 2).await;
    }
}

#[tokio::test]
async fn websocket_monitor_preserves_guarded_command_reconciliation() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.websocket = true;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    until(async || !f.shared.machine.lock().await.subscriptions.is_empty()).await;
    // This field differs from HTTP and makes baseline installation observable.
    f.shared
        .ws_messages
        .send(
            json!({"method":"notify_status_update","params":[{"heater_bed":{"temperature":61}},2]}),
        )
        .unwrap();
    until(async || b.printer("test").await.unwrap().bed_temperature == Some(61.0)).await;
    b.clear("test").await.unwrap();
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![
            "/printer/print/start",
            "/printer/print/pause",
            "/printer/print/resume",
            "/printer/print/cancel"
        ]
    );
    b.shutdown().await.unwrap();
    until(async || f.shared.machine.lock().await.ws_closed == 1).await;
}

#[tokio::test]
async fn websocket_loss_invalidates_a_status_read_waiting_for_http_history() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.websocket = true;
    let c = Arc::new(Client::new(f.config().printers.remove(0)).unwrap());
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    f.shared.machine.lock().await.block = Some("/server/history/list".into());
    let pending = tokio::spawn({
        let c = c.clone();
        async move { c.snapshot().await }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        f.shared.entered.notified(),
    )
    .await
    .unwrap();
    f.shared.ws_messages.send(json!("drop")).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.bed_temperature == Some(59.0))
    })
    .await;
    f.shared.release.notify_one();
    assert!(pending.await.unwrap().is_err());
    c.shutdown().await;
}

#[tokio::test]
async fn websocket_subscribes_to_listed_additional_tools_and_tracks_the_active_tool() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.websocket = true;
        m.toolheads = 4;
        m.active_tool = "extruder2".into();
    }
    let mut p = f.config().printers.remove(0);
    p.kind = Some("snapmaker-u1".into());
    let c = Client::new(p).unwrap();
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    let s = c.snapshot().await.unwrap();
    assert_eq!(s.printer.nozzle_temperature, Some(202.0));
    {
        let m = f.shared.machine.lock().await;
        let names = &m.subscriptions[0]["params"]["objects"];
        for name in ["mcu", "extruder1", "extruder2", "extruder3"] {
            assert_eq!(names.get(name), Some(&Value::Null));
            assert!(s.objects.get(name).is_some());
        }
    }
    f.shared.ws_messages.send(json!({"method":"notify_status_update","params":[{"toolhead":{"extruder":"extruder3"},"extruder3":{"temperature":209}},3]})).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.nozzle_temperature == Some(209.0))
    })
    .await;
    c.shutdown().await;
}

#[tokio::test]
async fn checklist_sends_no_control_or_upload() {
    let f = Fake::new().await;
    let backend = Printers::one_shot(f.config()).unwrap();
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_real_backend_lists_restores_checks_and_reports_missing_jobs() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, format!("[backend]\nkind='printers'\n[slicer]\nkind='orcaslicer'\npath='{}'\ndatadir='{}'\n[[printers]]\nkind='moonraker'\nid='test'\nname='Test printer'\nmodel='Test model'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), std::env::temp_dir().display(), f.url)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    for args in [
        vec!["printers"],
        vec!["printers", "--json"],
        vec!["history", "--json"],
        vec!["printers"],
        vec!["printers", "--json"],
        vec!["check", "test"],
        vec!["check", "test", "--json"],
    ] {
        let out = run(&args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if args[0] == "printers" {
            if args.contains(&"--json") {
                let value: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(value[0]["id"], "test");
                assert_eq!(value[0]["state"], "idle");
            } else {
                assert!(String::from_utf8_lossy(&out.stdout).contains("Test printer: idle"));
            }
        }
    }
    let out = run(&["check", "missing"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "dutchman-print: Printer not found. Check its configured id.\n"
    );
    assert!(!out.status.success());
    assert!(
        f.commands().await.is_empty(),
        "Read-only CLI commands sent a machine action"
    );
}

#[tokio::test]
async fn api_checklist_only_reads_status() {
    use tower::ServiceExt as _;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().to_path_buf();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(f.config()).unwrap()), settings);
    for (id, expected) in [("test", StatusCode::OK), ("missing", StatusCode::NOT_FOUND)] {
        let request = axum::http::Request::get(format!("/api/v1/printers/{id}/check"))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if expected == StatusCode::OK {
            assert_eq!(body["printer"], "test");
            assert_eq!(body["reads"].as_array().unwrap().len(), 2);
            assert_eq!(body["reads"][0]["status"]["state"], "idle");
        } else {
            assert!(body["error"].is_string());
        }
    }
    let machine = f.shared.machine.lock().await;
    assert!(!machine.records.is_empty());
    assert!(machine.records.iter().all(|(method, _, _)| method == "GET"));
}

#[tokio::test]
async fn ipv6_literal_status_read() {
    let Some(listener) = ipv6::listener().await else {
        return;
    };
    let f = Fake::with_listener(listener).await;
    f.shared.machine.lock().await.websocket = true;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    c.shutdown().await;
}

#[tokio::test]
async fn malformed_http_replies_and_local_upload_refusals() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    for name in ["", "../job.gcode", "job_name.gcode", &"a".repeat(129)] {
        assert!(matches!(
            c.upload(name, b"G1").await,
            Err(Error::Unavailable)
        ));
    }
    assert!(f.shared.machine.lock().await.records.is_empty());
    for (code, body) in [
        (StatusCode::UNAUTHORIZED, "{}"),
        (StatusCode::BAD_GATEWAY, "{}"),
        (StatusCode::OK, "{"),
        (StatusCode::OK, "{}"),
    ] {
        f.shared.machine.lock().await.reply = Some((code, body.into()));
        let error = c.json("/server/info").await.unwrap_err();
        assert!(if code == StatusCode::UNAUTHORIZED {
            matches!(error, Error::Authentication)
        } else {
            matches!(error, Error::Unavailable)
        });
    }
    for (code, body) in [
        (StatusCode::CONFLICT, "{}"),
        (StatusCode::OK, r#"{"result":"refused"}"#),
    ] {
        f.shared.machine.lock().await.reply = Some((code, body.into()));
        assert!(matches!(c.command("/printer/print/pause").await,
            Err(Error::Refused(message)) if message == "Moonraker refused the command. Read fresh status before another action."));
    }
    for body in [
        r#"{"result":{"item":{"path":"other","root":"gcodes"}}}"#,
        r#"{"result":{"item":{"path":"job.gcode","root":"other"}}}"#,
    ] {
        f.shared.machine.lock().await.reply = Some((StatusCode::OK, body.into()));
        assert!(matches!(
            c.delete("job.gcode").await,
            Err(Error::Unavailable)
        ));
    }
    f.shared.machine.lock().await.reply = Some((StatusCode::NOT_FOUND, "{".into()));
    c.delete("job.gcode").await.unwrap();
    c.shutdown().await;
}

#[tokio::test]
async fn review_requires_complete_machine_identity_and_controller_information() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    let live = c.snapshot().await.unwrap();
    c.review(&live).await.unwrap();
    for (pointer, replacement, expected) in [
        ("/configfile/settings", Value::Null, "Machine configuration is missing. Review the printer before preparing."),
        ("/toolhead/extruder", json!("extruder9"), "Material slot assignments are unresolved. Use a reviewed single-extruder printer."),
        ("/mcu", Value::Null, "Controller firmware information is missing. Read fresh status and review the printer."),
        ("/mcu/mcu_version", json!(""), "Controller firmware information is missing. Read fresh status and review the printer."),
        ("/toolhead/axis_minimum", json!([]), "Machine identity, firmware, build volume, or nozzle information is missing. Review the printer configuration."),
        ("/toolhead/axis_maximum", json!([0,0,0]), "Machine identity, firmware, build volume, or nozzle information is missing. Review the printer configuration."),
        ("/configfile/settings/extruder/nozzle_diameter", json!(0), "Machine identity, firmware, build volume, or nozzle information is missing. Review the printer configuration."),
        ("/configfile/config", Value::Null, "Machine identity, firmware, build volume, or nozzle information is missing. Review the printer configuration."),
    ] {
        let mut altered = c.snapshot().await.unwrap();
        *altered.objects.pointer_mut(pointer).unwrap() = replacement;
        assert!(matches!(c.review(&altered).await, Err(Error::Refused(message)) if message == expected), "{pointer}");
    }
    assert!(f.commands().await.is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn websocket_invalid_updates_discard_cached_baseline() {
    for message in [
        json!("binary"),
        json!("invalid-json"),
        json!("close"),
        json!({"method":"notify_status_update","params":null}),
        json!({"method":"notify_status_update","params":[{},-1]}),
        json!({"method":"notify_status_update","params":[{},0]}),
        json!({"method":"notify_status_update","params":[{"heater_bed":false},3000]}),
    ] {
        let f = Fake::new().await;
        f.shared.machine.lock().await.websocket = true;
        let c = Client::new(f.config().printers.remove(0)).unwrap();
        c.snapshot().await.unwrap();
        websocket_baseline(&f, &c).await;
        f.shared.machine.lock().await.state = "paused".into();
        f.shared.ws_messages.send(message.clone()).unwrap();
        until(async || {
            c.snapshot()
                .await
                .is_ok_and(|s| s.printer.state == PrinterState::Paused)
        })
        .await;
        assert!(f.commands().await.is_empty(), "{message}");
        c.shutdown().await;
    }
}

#[tokio::test]
async fn websocket_heartbeats_and_unrelated_replies_preserve_the_baseline() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.websocket = true;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    for value in [json!("ping"), json!("pong"), json!({"id":99,"result":{}})] {
        f.shared.ws_messages.send(value).unwrap();
    }
    // The following marker is ordered after the heartbeat frames on the socket.
    f.shared.ws_messages.send(json!({"method":"notify_status_update","params":[{"heater_bed":{"temperature":64}},3000]})).unwrap();
    until(async || {
        c.snapshot()
            .await
            .is_ok_and(|s| s.printer.bed_temperature == Some(64.0))
    })
    .await;
    assert_eq!(f.shared.machine.lock().await.ws_connections, 1);
    assert!(f.commands().await.is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn readiness_and_offline_details_give_specific_next_steps() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    let mut live = c.snapshot().await.unwrap();
    dutchman_print::moonraker::ready(&live).unwrap();
    for state in [
        PrinterState::Busy,
        PrinterState::Offline,
        PrinterState::Printing,
        PrinterState::Paused,
        PrinterState::Error,
    ] {
        live.printer.state = state;
        assert!(
            matches!(dutchman_print::moonraker::ready(&live), Err(Error::Refused(message))
            if message == "Moonraker readiness is unknown or the printer is busy. Restore Klippy ready status before starting.")
        );
    }
    assert_eq!(
        c.offline(&Error::Authentication).detail.as_deref(),
        Some("Authentication failed. Check the Moonraker API key.")
    );
    assert_eq!(
        c.offline(&Error::Unavailable).detail.as_deref(),
        Some("Fresh Moonraker telemetry unavailable.")
    );
    assert!(f.commands().await.is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn exact_snapshot_identity_and_object_bounds() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    // HTTP fallback is intentional: no socket baseline is installed by this fixture.
    {
        let mut m = f.shared.machine.lock().await;
        m.webhook = "startup".into();
        m.progress = json!(0.6);
    }
    let snapshot = c.snapshot().await.unwrap();
    assert_eq!(
        snapshot.printer.detail.as_deref(),
        Some("Klippy startup. Wait for fresh ready status.")
    );
    assert_eq!(snapshot.printer.progress, Some(0.6));
    for (path, reply) in [
        (
            "/printer/objects/list",
            json!({"objects":vec!["extruder";1025]}),
        ),
        (
            "/printer/objects/list",
            json!({"objects":[format!("mcu {}", "x".repeat(129))]}),
        ),
        ("/server/history/list", json!({"jobs":[{"start_time":-1}]})),
    ] {
        f.shared
            .machine
            .lock()
            .await
            .path_replies
            .insert(path.into(), reply);
        assert!(
            matches!(c.snapshot().await, Err(Error::Unavailable)),
            "{path}"
        );
        f.shared.machine.lock().await.path_replies.clear();
    }
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "part.gcode".into();
        m.id = Some("abc".into());
    }
    for (path, reply) in [
        ("/server/files/metadata", json!({"filename":"other.gcode"})),
        (
            "/server/history/job",
            json!({"job":{"job_id":"other","filename":"part.gcode"}}),
        ),
    ] {
        f.shared
            .machine
            .lock()
            .await
            .path_replies
            .insert(path.into(), reply);
        assert!(
            matches!(c.snapshot().await, Err(Error::Unavailable)),
            "{path}"
        );
        f.shared.machine.lock().await.path_replies.clear();
    }
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|r| r.0 == "GET"));
    c.shutdown().await;
}

#[tokio::test]
async fn dispatch_review_rejects_missing_consumed_and_changed_preparations() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path());
    let b = Printers::new(f.config()).unwrap();
    let check = |result: Result<(), Error>, expected: &str| match result {
        // Review runs before anything is sent, so a refusal here may be either kind.
        Err(Error::NotSent(message) | Error::Refused(message)) => assert_eq!(message, expected),
        other => panic!("Expected {expected}, got {other:?}"),
    };
    check(
        b.review_action("start", "test", Some("absent")).await,
        "No matching tracked job. Read status to reconcile the printer.",
    );
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    let saved = dir.path().join("saved.json");
    b.save(&saved).await.unwrap();
    let original: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    for field in ["attempted", "digest", "info", "profiles"] {
        let mut state = original.clone();
        state["one"][field] = match field {
            "attempted" => json!(true),
            "digest" => json!("changed"),
            _ => Value::Null,
        };
        std::fs::write(&saved, serde_json::to_vec(&state).unwrap()).unwrap();
        b.restore(&saved).await.unwrap();
        check(
            b.review_action("start", "test", Some("one")).await,
            if field == "attempted" {
                "Start was already attempted. Check printer status to see whether the job started; do not repeat Start."
            } else {
                "Prepared file or printer changed. Prepare and review again."
            },
        );
        if field == "digest" {
            match b.start("one").await {
                Err(Error::Refused(message)) => assert_eq!(
                    message,
                    "Prepared file changed. Prepare and review the job again."
                ),
                other => panic!("Expected changed bytes refusal, got {other:?}"),
            }
        }
    }
    let mut state = original;
    state["one"]["attempted"] = json!(true);
    std::fs::write(&saved, serde_json::to_vec(&state).unwrap()).unwrap();
    b.restore(&saved).await.unwrap();
    check(
        b.review_action("cancel", "test", Some("one")).await,
        "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
    );
    assert!(f.commands().await.is_empty());
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|(method, _, _)| method == "GET"));
}

#[path = "helpers/proxy_environment.rs"]
mod proxy_environment;

#[tokio::test]
async fn proxy_environment_is_ignored() {
    if proxy_environment::check_in_child().await {
        return;
    }

    let listener = synthetic_server::listen().await;
    let f = Fake::with_listener(listener).await;
    f.shared.machine.lock().await.websocket = true;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
    websocket_baseline(&f, &c).await;
    c.shutdown().await;
}

#[tokio::test]
async fn simultaneous_starts_send_exactly_one_command() {
    {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        let before = f.commands().await.len();
        f.shared.machine.lock().await.concurrent = true;
        concurrent::two_starts(b.as_ref()).await;
        assert_eq!(f.commands().await.len(), before + 1);
    }
}

#[tokio::test]
async fn simultaneous_queue_dispatch_sends_exactly_one_command() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path());
    f.shared.machine.lock().await.concurrent = true;
    concurrent::queue_pair(
        Arc::new(concurrent::QueuePreparation(Arc::new(
            Printers::new(f.config()).unwrap(),
        ))),
        &std::fs::read(path).unwrap(),
    )
    .await;
    assert_eq!(f.commands().await.len(), 1);
}

#[tokio::test]
async fn stalled_start_reply_is_refused_exactly_and_never_repeated() {
    // Each case owns its loopback server and state; overlap the real deadlines.
    let case = |partial| async move {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.stall_start = Some(partial);
        let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))
            .await
            .unwrap();
        assert_eq!(result.unwrap_err().to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
        assert!(b.start("one").await.is_err());
        assert_eq!(f.commands().await.len(), 1);
    };
    tokio::join!(case(false), case(true));
}

#[tokio::test]
async fn stop_precedes_held_moonraker_start_pause_and_resume_replies() {
    use std::time::Duration;
    use tokio::time::timeout;
    for operation in ["start", "pause", "resume"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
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
async fn cancel_precedes_a_held_moonraker_start_reply() {
    use std::time::Duration;
    use tokio::time::timeout;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.hold_reply = Some("/printer/print/start".into());
    let start = tokio::spawn({
        let b = b.clone();
        async move { b.start("one").await }
    });
    timeout(Duration::from_secs(30), f.shared.entered.notified())
        .await
        .unwrap();
    let cancelled = timeout(Duration::from_secs(30), b.cancel("one"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.state, JobState::Cancelled);
    assert!(!start.is_finished());
    f.shared.release.notify_one();
    let started = timeout(Duration::from_secs(30), start)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(started.state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec!["/printer/print/start", "/printer/print/cancel"]
    );
}

#[path = "helpers/restart.rs"]
mod restart;

#[tokio::test]
async fn restart_saved_point_live_state_matrix() {
    for point in restart::POINTS {
        for live in ["ours", "other", "idle", "offline"] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("jobs.json");
            let raw = Printers::new(f.config()).unwrap().with_store(path.clone());
            raw.prepare("one", &input(dir.path()), "test", Options::default())
                .await
                .unwrap();
            let prepared: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            raw.start("one").await.unwrap();
            let confirmed: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let saved = restart::checkpoint(&prepared, &confirmed, point);
            std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
            drop(raw);
            {
                let mut m = f.shared.machine.lock().await;
                m.state = if live == "idle" {
                    "standby"
                } else {
                    "printing"
                }
                .into();
                if live == "offline" {
                    m.klippy = "disconnected".into();
                }
                if live == "other" {
                    m.name = "external.gcode".into();
                    m.id = Some("999999".into());
                }
            }
            let before = f.commands().await.len();
            let restored = Printers::new(f.config()).unwrap().with_store(path.clone());
            restored.restore_jobs(&path).await.unwrap();
            assert_eq!(
                f.commands().await.len(),
                before,
                "Recovery sent a command at {point}/{live}"
            );
            if live == "offline" {
                if point != "prepared" && point != "upload_done" {
                    assert!(restored.cancel("one").await.is_err());
                }
                assert_eq!(
                    serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["one"]
                        ["attempted"],
                    saved["one"]["attempted"]
                );
                continue;
            }
            let job = restored.job("one").await.unwrap();
            if live == "ours" && point != "prepared" && point != "upload_done" {
                assert_eq!(job.state, JobState::Printing, "{point}/{live}");
                restored.cancel("one").await.unwrap();
                assert_eq!(
                    restored.job("one").await.unwrap().state,
                    JobState::Cancelled
                );
            } else if live == "other" || live == "ours" {
                if live == "other" && point != "prepared" && point != "upload_done" {
                    assert!(restored.cancel("one").await.is_err(), "{point}/{live}");
                }
                let printer = restored.printer("test").await.unwrap();
                restored
                    .stop(
                        "test",
                        printer.job_id.as_deref().unwrap(),
                        printer.job_name.as_deref().unwrap(),
                        printer.job_path.as_deref(),
                    )
                    .await
                    .unwrap();
            }
            // Recovery itself must issue no Start, including on repeated recovery.
            restored.restore_jobs(&path).await.unwrap();
            let after = f.commands().await.len();
            assert_eq!(
                after,
                before + usize::from(live == "ours" || live == "other"),
                "{point}/{live}"
            );
        }
    }
}

#[tokio::test]
async fn lost_start_preserves_exact_message() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert_eq!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    b.pause("test").await.unwrap();
    f.shared.machine.lock().await.id = Some("000002".into());
    assert!(b.resume("test").await.is_err());
    f.shared.machine.lock().await.state = "complete".into();
    f.shared.machine.lock().await.history_state = "completed".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Paused);
    assert!(b.cancel("one").await.is_err());
    // A read cannot tie the replacement execution to this job, so it stays as it was.
    assert_eq!(b.job("one").await.unwrap().state, JobState::Paused);
    assert_eq!(
        f.commands().await,
        vec!["/printer/print/start", "/printer/print/pause"]
    );
}

#[path = "helpers/duet.rs"]
mod fleet_duet;
use fake::stalled_reply;

/// All traffic stays on loopback; slicing uses only the synthetic fixture binary.
#[tokio::test]
async fn eight_mixed_printers_isolate_status_controls_stop_and_history() {
    use std::time::Duration;
    use tokio::time::{timeout, Instant};

    let mut moons = Vec::new();
    for _ in 0..6 {
        moons.push(Fake::new().await);
    }
    let duet = fleet_duet::Fake::new().await;
    let slow = fleet_duet::Fake::new().await;
    let mut config = moons[0].config();
    config.printers.clear();
    for (index, fake) in moons.iter().enumerate() {
        let mut printer = fake.config().printers.remove(0);
        printer.id = format!("moon-{index}");
        config.printers.push(printer);
    }
    for (id, fake) in [("duet", &duet), ("slow", &slow)] {
        let mut printer = fake.config().printers.remove(0);
        printer.id = id.into();
        config.printers.push(printer);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = input(dir.path());
    let history = dir.path().join("history");
    std::fs::create_dir_all(&history).unwrap();
    let backend = Arc::new(
        Safety::new(Arc::new(Printers::new(config).unwrap())).with_history(history.clone()),
    );
    let healthy = ["moon-0", "moon-1", "moon-2", "moon-3", "duet"];
    for id in healthy {
        backend
            .prepare(id, &path, id, Options::default())
            .await
            .unwrap();
        backend.clear(id).await.unwrap();
        backend.start(id).await.unwrap();
    }
    // These two requests are never released. They must expire independently.
    for fake in &moons[4..] {
        fake.shared.machine.lock().await.block = Some("/server/info".into());
    }
    slow.shared.machine.lock().await.block = Some("/rr_model".into());
    let clock = frozen_time::FrozenTime::new();
    let began = Instant::now();
    let listing = tokio::spawn({
        let backend = backend.clone();
        async move { backend.printers().await }
    });
    for fake in &moons[4..] {
        timeout(Duration::from_secs(15), fake.shared.entered.notified())
            .await
            .unwrap();
    }
    timeout(Duration::from_secs(15), slow.shared.entered.notified())
        .await
        .unwrap();
    assert!(!listing.is_finished());

    // This printer answers late but within its status deadline.
    slow.shared.release.notify_one();
    drop(clock);
    let listed = timeout(Duration::from_secs(15), listing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(began.elapsed() < Duration::from_secs(15));
    assert_eq!(listed.len(), 8);
    for (index, printer) in listed.iter().enumerate() {
        let expected_id = match index {
            0..=5 => format!("moon-{index}"),
            6 => "duet".into(),
            _ => "slow".into(),
        };
        assert_eq!(printer.id, expected_id);
        let expected = match index {
            0..=3 | 6 => PrinterState::Printing,
            4..=5 => PrinterState::Offline,
            _ => PrinterState::Idle,
        };
        assert_eq!(printer.state, expected, "{expected_id}");
    }

    // Freeze deadlines while real socket events prove control isolation.
    let clock = frozen_time::FrozenTime::new();
    // Repeat the read with two silent peers while controls and Stop run.
    for fake in &moons[4..] {
        fake.shared.machine.lock().await.block = Some("/server/info".into());
    }
    let listing = tokio::spawn({
        let backend = backend.clone();
        async move { backend.printers().await }
    });
    for fake in &moons[4..] {
        timeout(Duration::from_secs(15), fake.shared.entered.notified())
            .await
            .unwrap();
    }
    // Exercise all healthy machines concurrently so the margin measures isolation,
    // rather than adding together five independent control deadlines.
    let mut actions = tokio::task::JoinSet::new();
    for id in healthy {
        let backend = backend.clone();
        actions.spawn(async move {
            backend.pause(id).await.unwrap();
            backend.resume(id).await.unwrap();
            let live = backend.printer(id).await.unwrap();
            assert_eq!(live.state, PrinterState::Printing);
            let stopped = backend
                .stop(
                    id,
                    live.job_id.as_deref().unwrap(),
                    live.job_name.as_deref().unwrap(),
                    live.job_path.as_deref(),
                )
                .await
                .unwrap();
            assert_eq!(stopped.state, PrinterState::Idle);
        });
    }
    timeout(Duration::from_secs(15), async {
        while let Some(result) = actions.join_next().await {
            result.unwrap();
        }
    })
    .await
    .unwrap();
    // The list must still be waiting on the two unresponsive peers when Stop
    // reaches every healthy server.
    assert!(
        !listing.is_finished(),
        "Healthy controls waited for unrelated status reads"
    );
    for fake in &moons[..4] {
        assert_eq!(
            fake.commands().await,
            vec![
                "/printer/print/start",
                "/printer/print/pause",
                "/printer/print/resume",
                "/printer/print/cancel",
            ]
        );
    }
    assert!(duet.commands().await.iter().any(|command| command == "M0"));
    drop(clock);
    timeout(Duration::from_secs(15), listing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    backend.flush_history().await;
    let rows = dutchman_print::history::query(&history, &Default::default())
        .await
        .unwrap();
    for id in healthy {
        let stopped: Vec<_> = rows
            .iter()
            .filter(|row| row.printer == id && row.outcome == "stopped")
            .collect();
        assert_eq!(stopped.len(), 1, "{id}");
        assert_eq!(stopped[0].job_id.as_deref(), Some(id));
        assert_eq!(
            stopped[0].printer_kind,
            if id == "duet" { "duet" } else { "moonraker" }
        );
    }
    assert!(!rows
        .iter()
        .any(|row| matches!(row.printer.as_str(), "moon-4" | "moon-5" | "slow")));
}

#[tokio::test]
async fn optional_status_leaves_never_hide_a_printing_printer() {
    let f = Fake::new().await;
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
            controls::optional_list(f.config(), field).await;
        }
    }
}

#[tokio::test]
async fn optional_progress_uses_the_documented_fallback() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "printing".into();
        m.name = "external.gcode".into();
    }
    for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
        f.shared.machine.lock().await.optional =
            Some(("/status/display_status/progress".into(), replacement));
        let backend = Printers::new(f.config()).unwrap();
        let printers = backend.printers().await.unwrap();
        assert_eq!(printers.len(), 1);
        assert_eq!(printers[0].state, PrinterState::Printing);
        assert_eq!(printers[0].progress, Some(0.25));
        assert!(printers[0].controls.iter().any(|c| c == "stop"));
    }
}

// Exercise the real CLI entry point alongside the backend owned by the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stop_beside_service_prepare_start_and_poll() {
    use std::time::Duration;
    use tokio::time::timeout;
    for phase in ["prepare", "start", "poll"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        dutchman_serve::prepare_data_dir(&data).unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='test'\nname='Test printer'\nmodel='Test model'\napi_key='secret'\nurl='{}'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), f.url)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let raw = Arc::new(
            Printers::new(f.config())
                .unwrap()
                .with_store(data.join("jobs.json")),
        );
        let service = Arc::new(Safety::new(raw.clone()).with_history(data.clone()));
        let model = input(dir.path());
        service
            .prepare("one", &model, "test", Options::default())
            .await
            .unwrap();
        service.clear("test").await.unwrap();
        if phase != "start" {
            service.start("one").await.unwrap();
        }
        {
            let mut machine = f.shared.machine.lock().await;
            if phase == "start" {
                machine.hold_reply = Some("/printer/print/start".into());
            } else {
                machine.block = Some(
                    if phase == "prepare" {
                        "/server/info"
                    } else {
                        "/server/history/list"
                    }
                    .into(),
                );
            }
        }
        let held = tokio::spawn({
            let service = service.clone();
            async move {
                match phase {
                    "prepare" => {
                        let _ = service
                            .prepare("two", &model, "test", Options::default())
                            .await;
                    }
                    "start" => {
                        let _ = service.start("one").await;
                    }
                    _ => {
                        let _ = service.job("one").await;
                    }
                }
            }
        });
        timeout(Duration::from_secs(30), f.shared.entered.notified())
            .await
            .unwrap();
        let before = std::fs::read(data.join("jobs.json")).unwrap();
        let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(&data)
            .args(["stop", "test", "--yes"])
            .kill_on_drop(true)
            .output();
        let out = timeout(Duration::from_secs(30), child)
            .await
            .unwrap()
            .unwrap();
        assert!(
            out.status.success(),
            "{phase}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!held.is_finished(), "Stop must finish before {phase}");
        assert_eq!(std::fs::read(data.join("jobs.json")).unwrap(), before);
        f.shared.release.notify_one();
        timeout(Duration::from_secs(30), held)
            .await
            .unwrap()
            .unwrap();
        service.poll_history_best_effort(false).await;
        service.flush_history().await;
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|p| p.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|p| p.as_str() == "/printer/print/start")
                .count(),
            1
        );
        assert_eq!(f.shared.machine.lock().await.state, "cancelled");
        // Repeated polling must keep the CLI Stop outcome and never duplicate it.
        service.poll_history_best_effort(false).await;
        service.flush_history().await;
        let rows = dutchman_print::history::query(&data, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            rows.iter().filter(|r| r.outcome == "stopped").count(),
            1,
            "{phase}: {rows:?}"
        );
        raw.shutdown().await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn service_stop_beside_cli_slicing() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    dutchman_serve::prepare_data_dir(&data).unwrap();
    let script = dir.path().join("slice.sh");
    // The CLI copies its input into its private job directory before invoking us.
    // Use an explicit test-owned barrier, independent of that working directory.
    let entered = dir.path().join("entered");
    let release = dir.path().join("release");
    let text = format!("#!/bin/sh\ntouch '{}'\ni=0\nwhile [ ! -f '{}' ] && [ $i -lt 60 ]; do sleep 1; i=$((i+1)); done\nexit 1\n", entered.display(), release.display());
    // Written by a child, so no other test can hold the script open while it is run.
    let mut writer = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\""])
        .arg(&script)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut writer.stdin.take().unwrap(), text.as_bytes()).unwrap();
    assert!(writer.wait().unwrap().success());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\ndatadir='{}'\n[[printers]]\nkind='moonraker'\nid='test'\nname='Test printer'\nmodel='Test model'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", script.display(), dir.path().display(), f.url)).unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let model = input(dir.path());
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(&data)
        .arg("print")
        .arg(&model)
        .args(["--printer", "test", "--bed-clear", "--yes"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !entered.exists() {
            assert!(child.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let raw = Arc::new(
        Printers::new(f.config())
            .unwrap()
            .with_store(data.join("jobs.json")),
    );
    let service = Safety::new(raw.clone()).with_history(data.clone());
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "printing".into();
        m.name = "external.gcode".into();
        m.id = Some("external".into());
    }
    let live = service.printer("test").await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(30),
        service.stop(
            "test",
            live.job_id.as_deref().unwrap(),
            live.job_name.as_deref().unwrap(),
            live.job_path.as_deref(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(child.try_wait().unwrap().is_none());
    std::fs::write(&release, b"release").unwrap();
    assert!(!tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    service.poll_history_best_effort(false).await;
    service.flush_history().await;
    let rows = dutchman_print::history::query(&data, &Default::default())
        .await
        .unwrap();
    // The stopped print was started elsewhere, and history lists only Print's own jobs.
    assert!(rows.iter().all(|r| r.outcome != "stopped"), "{rows:?}");
    let commands = f.commands().await;
    assert_eq!(
        commands
            .iter()
            .filter(|p| p.as_str() == "/printer/print/cancel")
            .count(),
        1
    );
    assert!(!commands.iter().any(|p| p == "/printer/print/start"));
    assert_eq!(f.shared.machine.lock().await.state, "cancelled");
    raw.shutdown().await.unwrap();
}

/// Exercise the installed command, rather than an in-process router, after a power loss.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_cold_start_with_six_offline_kinds_preserves_job_and_allows_stop() {
    const JOB: &str = "0123456789abcdef0123456789abcdef";
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    async fn request(
        address: std::net::SocketAddr,
        method: &str,
        path: &str,
        body: Value,
        token: Option<&str>,
    ) -> (u16, Value) {
        tokio::time::timeout(Duration::from_secs(40), async {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let body = body.to_string();
            let confirmation = token.map(|s| format!("Plugin-Confirmation: {s}\r\n")).unwrap_or_default();
            stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n{confirmation}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            let mut bytes = Vec::new();
            stream.take(1 << 20).read_to_end(&mut bytes).await.unwrap();
            let text = String::from_utf8(bytes).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
            (status, serde_json::from_str(body).unwrap())
        }).await.unwrap()
    }
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let fake = Fake::new().await;
    let backend = Printers::new(fake.config()).unwrap();
    backend
        .prepare(JOB, &input(root.path()), "test", Options::default())
        .await
        .unwrap();
    backend.clear("test").await.unwrap();
    assert_eq!(backend.start(JOB).await.unwrap().state, JobState::Printing);
    backend.save(&data.join("jobs.json")).await.unwrap();
    drop(backend);
    fake.shared.machine.lock().await.reply = Some((StatusCode::SERVICE_UNAVAILABLE, "{}".into()));
    fake.shared.machine.lock().await.records.clear();

    let silent = synthetic_server::listen().await;
    let silent_address = silent.local_addr().unwrap();
    let silent_task = synthetic_server::spawn(silent, |mut stream| async move {
        // Drain requests but never send headers; keep sockets open until teardown.
        let mut buffer = [0; 4096];
        while stream.read(&mut buffer).await.unwrap_or(0) != 0 {}
    });
    let _silent = synthetic_server::Task(silent_task);
    let refused = synthetic_server::listen_std();
    let refused_address = refused.local_addr().unwrap();
    drop(refused);
    let mut config = format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nid='test'\nname='Recovery'\nmodel='Synthetic'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nurl='{}'\napi_key='secret'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), fake.url);
    for (kind, address) in [
        ("prusalink", refused_address),
        ("octoprint", silent_address),
        ("duet", refused_address),
        ("duet-sbc", silent_address),
        ("repetier", refused_address),
    ] {
        config.push_str(&format!("[[printers]]\nid='{kind}'\nname='{kind}'\nmodel='Synthetic'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='{kind}'\nurl='http://{address}/'\n"));
        if matches!(kind, "duet" | "duet-sbc") {
            config.push_str("password='secret'\n");
        } else {
            config.push_str("api_key='secret'\n");
        }
        if kind == "repetier" {
            config.push_str("slug='synthetic'\n");
        }
    }
    let cfg = root.path().join("config.toml");
    std::fs::write(&cfg, config).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&cfg, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let listener = synthetic_server::listen_std();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .arg("--config")
        .arg(cfg)
        .arg("--data-dir")
        .arg(&data)
        .args(["serve", "--listen", &address.to_string()])
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = Child(command.spawn().unwrap());
    let began = Instant::now();
    loop {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            break;
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "serve exited during startup"
        );
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "serve did not listen within startup allowance"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (code, printers) = request(address, "GET", "/api/v1/printers", Value::Null, None).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers.as_array().unwrap().len(), 6);
    for printer in printers.as_array().unwrap() {
        assert_eq!(printer["state"], "offline", "{printer}");
        assert!(!printer["detail"].as_str().unwrap().is_empty(), "{printer}");
    }
    assert!(
        fake.commands().await.is_empty(),
        "startup must not replay Start"
    );
    fake.shared.machine.lock().await.reply = None;
    // The saved job is still there once its printer answers.
    let (code, job) = request(
        address,
        "GET",
        &format!("/api/v1/jobs/{JOB}"),
        Value::Null,
        None,
    )
    .await;
    assert_eq!(code, 200, "{job}");
    assert_eq!(job["id"], JOB);
    assert_eq!(job["printer"], "test");
    let (code, challenge) = request(
        address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"stop","printer":"test"}),
        None,
    )
    .await;
    assert_eq!(code, 201, "{challenge}");
    let (code, result) = request(
        address,
        "POST",
        "/api/v1/printers/test/stop",
        json!({"confirmation":challenge["id"]}),
        Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
    )
    .await;
    assert_eq!(code, 200, "{result}");
    let commands = fake.commands().await;
    assert_eq!(commands, vec!["/printer/print/cancel"]);
}

#[tokio::test]
async fn moonraker_and_u1_two_failed_websocket_reconnects_do_not_duplicate_stop() {
    // Each case owns its printer and server, so the real waits can overlap.
    let case = |kind: &'static str| async move {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.websocket = true;
            m.state = "printing".into();
            m.name = "part.gcode".into();
        }
        let mut printer = f.config().printers.remove(0);
        printer.kind = Some(kind.into());
        let c = Client::new(printer).unwrap();
        assert_eq!(
            c.snapshot().await.unwrap().printer.state,
            PrinterState::Printing
        );
        websocket_baseline(&f, &c).await;
        {
            let mut m = f.shared.machine.lock().await;
            m.refuse_websockets = 2;
            m.hold_baseline = true;
            // HTTP polling is the monitor's fallback. Lose it too to model an
            // unreachable printer, rather than a healthy HTTP-only printer.
            m.reply = Some((StatusCode::SERVICE_UNAVAILABLE, "offline".into()));
            m.records.clear();
        }
        f.shared.ws_messages.send(json!("drop")).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                if let Err(error) = c.snapshot().await {
                    assert_eq!(c.offline(&error).state, PrinterState::Offline);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            loop {
                let m = f.shared.machine.lock().await;
                if m.refused_websockets == 2 && m.ws_connections == 2 {
                    break;
                }
                drop(m);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        f.shared.machine.lock().await.reply = None;
        f.shared.baseline_release.notify_one();
        until(async || {
            c.snapshot()
                .await
                .is_ok_and(|s| s.printer.state == PrinterState::Printing)
        })
        .await;
        c.command("/printer/print/cancel").await.unwrap();
        assert_eq!(f.commands().await, vec!["/printer/print/cancel"], "{kind}");
        c.shutdown().await;
    };
    tokio::join!(case("moonraker"), case("snapmaker-u1"));
}

/// HTTP readers share a service with four peers that never send a reply.
#[tokio::test]
async fn basic_http_pages_and_second_browser_remain_bounded_while_four_printers_hang() {
    use std::time::{Duration, Instant};
    use synthetic_server::Task as Silent;
    use tokio::{io::AsyncReadExt as _, time::timeout};
    use tower::ServiceExt as _;

    async fn page(app: Router, path: &'static str) {
        let began = Instant::now();
        let response = app
            .oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        if path == "/healthz" {
            assert_eq!(value["service"], "dutchman-print");
        } else {
            assert!(value.is_array(), "{path}: {value}");
        }
        assert!(began.elapsed() < Duration::from_secs(15), "{path}");
    }

    let healthy = Fake::new().await;
    {
        let mut m = healthy.shared.machine.lock().await;
        m.state = "printing".into();
        m.name = "external.gcode".into();
        m.id = Some("000001".into());
    }
    let mut config = healthy.config();
    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut servers = Vec::new();
    for index in 0..4 {
        let listener = synthetic_server::listen().await;
        let address = listener.local_addr().unwrap();
        let mut printer = config.printers[0].clone();
        printer.id = format!("silent-{index}");
        printer.url = Some(format!("http://{address}"));
        config.printers.push(printer);
        let sent = sent.clone();
        servers.push(Silent(synthetic_server::spawn(
            listener,
            move |mut socket| {
                let sent = sent.clone();
                async move {
                    // Drain requests, retain the socket, and never reply, including
                    // to subsequent readers. EOF closes only this client's socket.
                    let mut bytes = [0; 4096];
                    let mut announced = false;
                    while let Ok(count) = socket.read(&mut bytes).await {
                        if count == 0 {
                            break;
                        }
                        if !announced {
                            sent.send(index).unwrap();
                            announced = true;
                        }
                    }
                }
            },
        )));
    }
    let backend = Arc::new(Printers::new(config).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(backend, settings);
    let mut baseline = Duration::ZERO;
    for browsers in [1, 2] {
        let began = Instant::now();
        let mut reads = tokio::task::JoinSet::new();
        for _ in 0..browsers {
            reads.spawn(page(app.clone(), "/api/v1/printers"));
        }
        timeout(Duration::from_secs(15), async {
            let mut contacted = std::collections::BTreeSet::new();
            while contacted.len() < 4 {
                contacted.insert(received.recv().await.unwrap());
            }
        })
        .await
        .unwrap();
        assert!(
            reads.try_join_next().is_none(),
            "Status reads must be pending"
        );
        // Both browser workloads run while actual printer sockets are held.
        for _ in 0..browsers {
            for path in ["/healthz", "/api/v1/queue", "/api/v1/history"] {
                reads.spawn(page(app.clone(), path));
            }
        }
        if browsers == 2 {
            timeout(
                Duration::from_secs(15),
                api_action(&app, "stop", None, 9001),
            )
            .await
            .unwrap();
            assert_eq!(healthy.commands().await, vec!["/printer/print/cancel"]);
        }
        timeout(
            Duration::from_secs(40).saturating_sub(began.elapsed()),
            async {
                while let Some(result) = reads.join_next().await {
                    result.unwrap();
                }
            },
        )
        .await
        .unwrap();
        let elapsed = began.elapsed();
        if browsers == 1 {
            baseline = elapsed;
        } else {
            assert!(
                elapsed <= baseline + Duration::from_secs(8),
                "Second browser serialized reads: one={baseline:?}, two={elapsed:?}"
            );
        }
    }
    drop(servers);
}

#[cfg(unix)]
#[path = "helpers/stalled_save.rs"]
mod stalled_save;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_disk_stop_cancel_and_start_boundaries() {
    // Each case owns its printer, server, and files, so the real waits can overlap.
    let case = |action: &'static str, file: &'static str| async move {
        // History is asynchronous audit data, not a Start authorization save.
        if action == "start" && file == "history-pending.new" {
            return;
        }
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        stalled_save::exercise(
            Arc::new(concurrent::QueuePreparation(Arc::new(
                Printers::new(f.config())
                    .unwrap()
                    .with_store(dir.path().join("jobs.json")),
            ))),
            dir.path(),
            &std::fs::read(path).unwrap(),
            file,
            action,
        )
        .await;
        let m = f.shared.machine.lock().await;
        let starts = m
            .records
            .iter()
            .filter(|(method, path, _)| method == "POST" && path == "/printer/print/start")
            .count();
        let stops = m
            .records
            .iter()
            .filter(|(method, path, _)| method == "POST" && path == "/printer/print/cancel")
            .count();
        assert_eq!(starts, usize::from(action != "start"), "{action}: {file}");
        assert_eq!(stops, usize::from(action != "start"), "{action}: {file}");
    };
    futures_util::future::join_all(["stop", "cancel", "start"].into_iter().flat_map(|action| {
        ["jobs.new", "queue.new", "history-pending.new"].map(|file| case(action, file))
    }))
    .await;
}

// Both owners of the shared state are real executables, rather than an in-process router.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_serve_and_cli_stop_during_prepare_start_and_poll_survive_restart() {
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    async fn raw_request(
        address: std::net::SocketAddr,
        method: &str,
        path: &str,
        body: Vec<u8>,
        token: Option<&str>,
        content_type: &str,
    ) -> (u16, Value) {
        tokio::time::timeout(Duration::from_secs(40), async {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();

            let confirmation = token.map(|s| format!("Plugin-Confirmation: {s}\r\n")).unwrap_or_default();
            stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: {content_type}\r\n{confirmation}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
            let mut bytes = Vec::new();
            stream.take(1 << 20).read_to_end(&mut bytes).await.unwrap();
            let text = String::from_utf8(bytes).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
            (status, if body.is_empty() { Value::Null } else { serde_json::from_str(body).unwrap() })
        }).await.unwrap()
    }

    async fn request(
        address: std::net::SocketAddr,
        method: &str,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        // The service leaves a body that a read does not need unread, and a Mac then drops the
        // answer when the connection closes.
        let body = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        raw_request(
            address,
            method,
            path,
            body,
            // Each confirmed action needs a token of its own.
            Some(&dutchman_print::new_job_id().unwrap().repeat(2)),
            "application/json",
        )
        .await
    }
    async fn action(address: std::net::SocketAddr, action: &str, job: &str) -> (u16, Value) {
        let intent = if action == "start" {
            json!({"action":action,"printer":"test","job":job})
        } else {
            json!({"action":action,"printer":"test"})
        };
        let (code, challenge) = request(address, "POST", "/api/v1/confirmations", intent).await;
        assert_eq!(code, 201, "{challenge}");
        let path = if action == "start" {
            format!("/api/v1/jobs/{job}/start")
        } else {
            format!("/api/v1/printers/test/{action}")
        };
        request(
            address,
            "POST",
            &path,
            json!({"confirmation":challenge["id"]}),
        )
        .await
    }
    async fn launch(config: &Path, data: &Path) -> (Child, std::net::SocketAddr) {
        let listener = synthetic_server::listen_std();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let mut child = Child(
            std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(config)
                .arg("--data-dir")
                .arg(data)
                .args(["serve", "--listen", &address.to_string()])
                .env_remove("DUTCHMAN_PRINT_PASSWORD")
                .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let began = Instant::now();
        loop {
            if tokio::net::TcpStream::connect(address).await.is_ok() {
                break;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "serve exited during startup"
            );
            assert!(
                began.elapsed() < Duration::from_secs(40),
                "serve did not listen"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        (child, address)
    }
    for phase in ["prepare", "start", "poll"] {
        const JOB: &str = "0123456789abcdef0123456789abcdef";
        let f = Fake::new().await;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        dutchman_serve::prepare_data_dir(&data).unwrap();
        let model = input(root.path());
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let reviewed = Safety::new(raw.clone()).with_history(data.clone());
        reviewed
            .prepare(JOB, &model, "test", Options::default())
            .await
            .unwrap();
        raw.save(&data.join("jobs.json")).await.unwrap();
        reviewed.save(&data.join("safety.json")).await.unwrap();
        drop((reviewed, raw));
        let config = root.path().join("config.toml");
        std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nkind='moonraker'\nid='test'\nname='Test printer'\nmodel='Test model'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), f.url)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let (child, address) = launch(&config, &data).await;
        // A review allows one second for loading the saved jobs, which a busy computer can miss
        // right after the start. This read waits until they are loaded.
        let (code, job) =
            request(address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null).await;
        assert_eq!(code, 200, "{phase}: {job}");
        assert_eq!(action(address, "clear", JOB).await.0, 204);
        if phase != "start" {
            assert_eq!(action(address, "start", JOB).await.0, 200);
        }
        {
            let mut m = f.shared.machine.lock().await;
            if phase == "start" || phase == "prepare" {
                m.hold_reply = Some(
                    if phase == "start" {
                        "/printer/print/start"
                    } else {
                        "/server/info"
                    }
                    .into(),
                );
            } else {
                m.block = Some("/server/history/list".into());
            }
        }
        let bytes = std::fs::read(&model).unwrap();
        let held = tokio::spawn(async move {
            match phase {
                "start" => action(address, "start", JOB).await,
                "prepare" => {
                    raw_request(
                        address,
                        "POST",
                        "/api/v1/jobs?printer=test",
                        bytes,
                        None,
                        "model/3mf",
                    )
                    .await
                }
                _ => request(address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null).await,
            }
        });
        tokio::time::timeout(Duration::from_secs(40), f.shared.entered.notified())
            .await
            .unwrap();
        let out = tokio::time::timeout(
            Duration::from_secs(40),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&config)
                .arg("--data-dir")
                .arg(&data)
                .args(["stop", "test", "--yes"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            out.status.success(),
            "{phase}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!held.is_finished(), "Stop must finish before {phase}");
        f.shared.release.notify_one();
        // The held request may succeed or be refused, but it must still be answered.
        let response = tokio::time::timeout(Duration::from_secs(40), held)
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("{phase}: {error}"));
        assert!(response.0 < 500, "{phase}: {response:?}");
        let began = Instant::now();
        loop {
            let (code, job) =
                request(address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null).await;
            assert_eq!(code, 200, "{phase}: {job}");
            if job["state"] == "cancelled" {
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(40), "{phase}: {job}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let began = Instant::now();
        loop {
            let rows = dutchman_print::history::query(&data, &Default::default())
                .await
                .unwrap();
            if rows.iter().any(|r| r.outcome == "stopped") {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(40),
                "{phase}: stopped history was not saved"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(child);
        let (restarted, address) = launch(&config, &data).await;
        let (code, job) =
            request(address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null).await;
        assert_eq!(code, 200, "{phase}: {job}");
        assert_eq!(job["state"], "cancelled", "{phase}: {job}");
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|p| p.as_str() == "/printer/print/cancel")
                .count(),
            1,
            "{phase}"
        );
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|p| p.as_str() == "/printer/print/start")
                .count(),
            1,
            "{phase}: Start must never be replayed"
        );
        let rows = dutchman_print::history::query(&data, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            rows.iter().filter(|r| r.outcome == "stopped").count(),
            1,
            "{phase}"
        );
        drop(restarted);
    }
}

#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.name = "external.gcode".into();
            m.id = Some("E123".into());
            m.state = "printing".into();
            m.history_state = "in_progress".into();
        }
        let (dir, app) = controls::stop_app(f.config(), file);
        controls::confirmed_stop(&app, "test").await;
        assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
        controls::unchanged(dir.path(), file);
    }
}

// Exercise the shipped command parser, error renderer and exit status, rather
// than calling the command implementation in-process.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cli_damaged_safety_refuses_actions_but_stop_still_reaches_printer() {
    use std::hash::{Hash as _, Hasher as _};
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='test'\nname='Test printer'\nmodel='Synthetic'\napi_key='secret'\nurl='{}'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), f.url)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(&config).unwrap().hash(&mut hash);
    let state = data.join(format!("simulation-{:016x}.printers.json", hash.finish()));
    let damaged = state.with_extension("safety.json");
    std::fs::write(&damaged, b"{damaged").unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(&data)
            .args(args)
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let file = input(dir.path());
    for args in [
        vec![
            "print",
            file.to_str().unwrap(),
            "--printer",
            "test",
            "--bed-clear",
            "--yes",
        ],
        vec!["pause", "test", "--yes"],
        vec!["resume", "test", "--yes"],
        vec!["cancel", "synthetic-job", "--yes"],
        vec!["clear", "test", "--yes"],
    ] {
        let out = run(&args);
        assert!(!out.status.success(), "{args:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("Cannot read safety.json. Check the private data folder and restore a valid backup."), "{args:?}: {error}");
        assert!(
            f.shared.machine.lock().await.records.is_empty(),
            "{args:?} contacted the printer"
        );
        assert_eq!(std::fs::read(&damaged).unwrap(), b"{damaged");
    }

    // Queue is a client of the service, which uses an unprefixed safety file.
    let service_data = dir.path().join("service");
    std::fs::create_dir(&service_data).unwrap();
    let service_damage = service_data.join("safety.json");
    std::fs::write(&service_damage, b"{damaged").unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = service_data;
    let app = dutchman_print::router(Arc::new(Printers::new(f.config()).unwrap()), settings);
    let listener = synthetic_server::listen().await;
    let server = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let out = run(&["queue", "--server", &server, "list"]);
    task.abort();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains(
            "Cannot read safety.json. Check the private data folder and restore a valid backup."
        ),
        "{error}"
    );
    assert!(f.shared.machine.lock().await.records.is_empty());
    assert_eq!(std::fs::read(&service_damage).unwrap(), b"{damaged");

    {
        let mut machine = f.shared.machine.lock().await;
        machine.state = "printing".into();
        machine.name = "synthetic.gcode".into();
        machine.id = Some("E123".into());
        machine.history_state = "in_progress".into();
    }
    let out = run(&["stop", "test", "--yes"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
    assert_eq!(std::fs::read(&damaged).unwrap(), b"{damaged");
    assert_eq!(std::fs::read(&service_damage).unwrap(), b"{damaged");
}

#[cfg(unix)]
#[path = "helpers/recovery_service.rs"]
mod recovery_service;
#[cfg(unix)]
#[path = "helpers/stop_then_load.rs"]
mod stop_then_load;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_job_is_not_revived_when_saved_files_load_late() {
    stop_then_load::check("moonraker").await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_cancel_overtakes_startup_reads_without_replaying_commands() {
    stop_then_load::check_cancel("moonraker").await;
}

// The third live read is inside Stop, after its command mutex is acquired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cli_stop_deadline_preserves_nothing_sent_error_and_refusal_exit() {
    use std::time::Duration;
    const MESSAGE: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "external.gcode".into();
        m.id = Some("E123".into());
        m.state = "printing".into();
        m.history_state = "in_progress".into();
        m.block_info_read = Some(3);
    }
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='test'\nname='Synthetic'\nmodel='Synthetic'\napi_key='secret'\nurl='{}'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), f.url)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["stop", "test", "--yes"])
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"error": MESSAGE, "sent": false})
    );
    assert!(String::from_utf8_lossy(&out.stderr)
        .lines()
        .any(|line| line == format!("dutchman-print: {MESSAGE}")));
    f.shared.release.notify_one();
    assert!(f.commands().await.is_empty());
    let history = match std::fs::read_to_string(dir.path().join("data/history.jsonl")) {
        Ok(history) => history,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => panic!("Cannot read synthetic history: {error}"),
    };
    for line in history.lines() {
        assert_ne!(
            serde_json::from_str::<Value>(line).unwrap()["outcome"],
            "stopped"
        );
    }
}

// Cancel reads status for the job and confirmation before entering its send budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cli_cancel_deadline_preserves_running_job_and_refusal_exit() {
    use std::time::Duration;
    const MESSAGE: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='test'\nname='Synthetic'\nmodel='Synthetic'\napi_key='secret'\nurl='{}'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), f.url)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    use std::hash::{Hash as _, Hasher as _};
    let data = dir.path().join("data");
    dutchman_serve::prepare_data_dir(&data).unwrap();
    let raw = Arc::new(Printers::new(f.config()).unwrap());
    let safety = Safety::new(raw.clone());
    let model = input(dir.path());
    safety
        .prepare("one", &model, "test", Options::default())
        .await
        .unwrap();
    safety.clear("test").await.unwrap();
    safety.start("one").await.unwrap();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(&config).unwrap().hash(&mut hash);
    let state = data.join(format!("simulation-{:016x}.printers.json", hash.finish()));
    raw.save(&state).await.unwrap();
    safety
        .save(&state.with_extension("safety.json"))
        .await
        .unwrap();
    drop((safety, raw));
    {
        let mut m = f.shared.machine.lock().await;
        m.records.clear();
        // Job lookup, issue (printer/job/review), consume (job/printer),
        // Safety's before-state read, then Cancel's bounded live read.
        m.block_info_read = Some(8);
    }
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["cancel", "one", "--yes"])
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"error": MESSAGE, "sent": false})
    );
    assert!(String::from_utf8_lossy(&out.stderr)
        .lines()
        .any(|line| line == format!("dutchman-print: {MESSAGE}")));
    f.shared.release.notify_one();
    assert!(f.commands().await.is_empty());
    let history = match std::fs::read_to_string(data.join("history.jsonl")) {
        Ok(history) => history,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => panic!("Cannot read synthetic history: {error}"),
    };
    for line in history.lines() {
        assert_ne!(
            serde_json::from_str::<Value>(line).unwrap()["outcome"],
            "stopped"
        );
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert_eq!(saved["one"]["job"]["state"], "printing");
}

#[path = "helpers/shutdown_matrix.rs"]
mod shutdown_matrix;

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_protocol_reply_at_shutdown() {
    for action in ["stop", "cancel"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let case = shutdown_matrix::Case::prepared(
            raw,
            dir.path(),
            "test",
            "one",
            &input(dir.path()),
            action,
        )
        .await;
        f.shared.machine.lock().await.hold_reply = Some("/printer/print/cancel".into());

        case.drain(&f.shared.entered, &f.shared.release, "test", action)
            .await;
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|command| command.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_before_dispatch_at_shutdown() {
    for boundary in [
        shutdown_matrix::Boundary::CommandLock,
        shutdown_matrix::Boundary::LiveStatus,
    ] {
        for action in ["stop", "cancel"] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let raw = Arc::new(Printers::new(f.config()).unwrap());
            let root = dir.path();
            let (case, pending) = shutdown_matrix::Case::pending_prepared(
                raw,
                root,
                "test",
                "one",
                &input(dir.path()),
                action,
                boundary,
            )
            .await;
            let drain = case.drain(&pending.entered, &pending.release, "test", action);
            // No protocol Stop has been sent before the boundary is released.
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c.as_str() == "/printer/print/cancel")
                    .count(),
                0
            );
            drain.await;
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c.as_str() == "/printer/print/cancel")
                    .count(),
                1
            );
        }
    }
}

#[tokio::test]
async fn shutdown_drains_stop_with_real_command_lock_and_live_status() {
    use std::time::Duration;
    use tokio::time::timeout;
    for pause_pending in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let mut case = shutdown_matrix::Case::prepared(
            raw.clone(),
            dir.path(),
            "test",
            "one",
            &input(dir.path()),
            "stop",
        )
        .await;
        let pause = if pause_pending {
            f.shared.machine.lock().await.hold_reply = Some("/printer/print/pause".into());
            let backend = raw.clone();
            let task = tokio::spawn(async move { backend.pause("test").await });
            timeout(Duration::from_secs(30), f.shared.entered.notified())
                .await
                .unwrap();
            assert!(!task.is_finished());
            Some(task)
        } else {
            None
        };
        case.confirm_stop("test").await;
        f.shared.machine.lock().await.hold_status = true;
        case.drain_live_status(&f.shared.status_entered, &f.shared.status_release)
            .await;
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|c| c.as_str() == "/printer/print/cancel")
                .count(),
            1
        );
        if let Some(pause) = pause {
            assert!(
                !pause.is_finished(),
                "Pause must still hold the production command lock"
            );
            f.shared.release.notify_one();
            timeout(Duration::from_secs(30), pause)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }
}

#[path = "helpers/cura.rs"]
mod cura;

#[tokio::test]
async fn cura_job_starts_only_while_its_files_are_unchanged() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = cura::ready(f.config(), dir.path()).await;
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
    let f = Fake::new().await;
    let started = sliced::start(f.config()).await;
    let sent = f.commands().await.len();
    assert!(sent > 0);
    sliced::stop(&started).await;
    assert!(f.commands().await.len() > sent);
}

#[tokio::test]
async fn sliced_gcode_ignores_the_cura_files_of_its_printer() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = cura::configure(sliced::named(f.config()), dir.path());
    let b = Arc::new(Safety::new(Arc::new(Printers::new(config).unwrap())));
    let path = dir.path().join("input.gcode");
    std::fs::write(&path, sliced::GCODE).unwrap();
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    std::fs::write(dir.path().join("quality.json"), r#"{"changed":true}"#).unwrap();
    cura::start(&b).await;
    assert_eq!(f.commands().await.len(), 1);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
}

#[tokio::test]
async fn sliced_gcode_changed_after_review_never_starts() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = sliced::named(f.config());
    let b = Arc::new(Safety::new(Arc::new(Printers::new(config).unwrap())));
    let path = dir.path().join("input.gcode");
    std::fs::write(&path, sliced::GCODE).unwrap();
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    std::fs::write(&path, sliced::GCODE.replace("X0", "X9")).unwrap();
    b.clear("test").await.unwrap();
    let error = b.start("one").await.unwrap_err().to_string();
    assert!(error.contains("changed"), "{error}");
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn sliced_gcode_sends_the_bytes_that_were_checked() {
    let f = Fake::new().await;
    sliced::sends_the_checked_bytes(f.config(), "/server/files/metadata").await;
}

#[tokio::test]
async fn a_sliced_job_is_refused_when_the_printer_setup_changed_after_review() {
    let f = Fake::new().await;
    sliced::setup_change_refuses_start(f.config()).await;
    assert!(f.commands().await.is_empty());
}

#[path = "helpers/twin.rs"]
mod twin;

#[tokio::test]
async fn an_identical_twin_starts_a_shared_file_only_on_dispatch() {
    let (a, b) = (Fake::new().await, Fake::new().await);
    let offered = twin::offer(twin::pair(a.config(), b.config())).await;
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
    offered.dispatch().await;
    assert!(a.commands().await.is_empty());
    assert!(!b.commands().await.is_empty());
}

#[tokio::test]
async fn stop_reaches_a_live_job_while_busy_or_in_error() {
    for (webhook, active, reported) in [("startup", None, "busy"), ("ready", Some(false), "error")]
    {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.name = "external.gcode".into();
            m.id = Some("E123".into());
            m.state = "printing".into();
            m.history_state = "in_progress".into();
            m.webhook = webhook.into();
            m.active = active;
        }
        let (_dir, app) = controls::stop_app(f.config(), None);
        let ready = async {
            // The printer becomes ready again only after it has taken the cancel.
            while f.commands().await.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            f.shared.machine.lock().await.webhook = "ready".into();
        };
        tokio::join!(
            controls::confirmed_stop_while(&app, "test", reported),
            async {
                tokio::time::timeout(std::time::Duration::from_secs(60), ready)
                    .await
                    .unwrap();
            }
        );
        assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
    }
}

#[tokio::test]
async fn stop_after_a_print_ended_in_error_says_no_job_is_running() {
    for ended in ["error", "klippy_shutdown"] {
        let f = Fake::new().await;
        let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
        {
            let mut m = f.shared.machine.lock().await;
            m.name = "external.gcode".into();
            m.id = Some("E123".into());
            m.state = "error".into();
            m.history_state = ended.into();
        }
        let live = b.printer("test").await.unwrap();
        assert_eq!(live.state, PrinterState::Error);
        let error = b
            .stop("test", "E123", "external.gcode", live.job_path.as_deref())
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::NotSent(ref m) if m == "No print job is running on this printer. Nothing was sent."),
            "{ended}: {error}"
        );
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn stop_reaches_an_error_state_whose_history_is_still_in_progress() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "external.gcode".into();
        m.id = Some("E123".into());
        m.state = "error".into();
        m.history_state = "in_progress".into();
    }
    let (_dir, app) = controls::stop_app(f.config(), None);
    controls::confirmed_stop_while(&app, "test", "error").await;
    assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
}

#[tokio::test]
async fn stop_confirmed_twice_at_once_sends_one_command() {
    let f = Fake::new().await;
    let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    {
        let mut m = f.shared.machine.lock().await;
        m.name = "external.gcode".into();
        m.id = Some("E123".into());
        m.state = "printing".into();
        m.history_state = "in_progress".into();
    }
    let live = b.printer("test").await.unwrap();
    let stop = || {
        b.stop(
            "test",
            live.job_id.as_deref().unwrap(),
            live.job_name.as_deref().unwrap(),
            live.job_path.as_deref(),
        )
    };
    let (first, second) = tokio::join!(stop(), stop());
    // The later one waits, then finds that the job it was confirmed for is gone.
    assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
    let refused = first.err().or(second.err()).unwrap();
    assert!(matches!(refused, Error::NotSent(_)), "{refused:?}");
    assert_eq!(f.commands().await, vec!["/printer/print/cancel"]);
}

#[tokio::test]
async fn listing_waiting_jobs_contacts_no_printer() {
    use tower::ServiceExt as _;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let backend = dutchman_print::printers::Printers::new(sliced::named(f.config())).unwrap();
    let app = dutchman_print::router(std::sync::Arc::new(backend), settings);
    let upload = axum::http::Request::post("/api/v1/jobs?printer=test")
        .header("content-type", "text/x.gcode")
        .body(axum::body::Body::from(sliced::GCODE))
        .unwrap();
    assert_eq!(app.clone().oneshot(upload).await.unwrap().status(), 201);
    // The service's own printer watch may read in between, so one quiet round is enough.
    let mut quiet = false;
    for _ in 0..5 {
        let before = f.shared.machine.lock().await.records.len();
        let list = axum::http::Request::get("/api/v1/jobs")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(list).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(listing["jobs"].as_array().unwrap().len(), 1, "{listing}");
        quiet |= f.shared.machine.lock().await.records.len() == before;
    }
    assert!(quiet, "Listing read the printer every time.");
}

/// The printer may be printing it, so no second copy may come from the queue.
#[tokio::test]
async fn a_job_with_a_lost_start_cannot_be_queued() {
    use tower::ServiceExt as _;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let backend = std::sync::Arc::new(
        dutchman_print::printers::Printers::new(sliced::named(f.config())).unwrap(),
    );
    let app = dutchman_print::router(backend.clone(), settings);
    let send = |request: axum::http::Request<axum::body::Body>| {
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (status, value)
        }
    };
    let upload = axum::http::Request::post("/api/v1/jobs?printer=test")
        .header("content-type", "text/x.gcode")
        .body(axum::body::Body::from(sliced::GCODE))
        .unwrap();
    let (status, job) = send(upload).await;
    assert_eq!(status, 201, "{job}");
    let id = job["id"].as_str().unwrap();
    backend.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    let lost = backend.start(id).await.unwrap_err().to_string();
    assert!(lost.contains("The reply to Start was lost."), "{lost}");
    for body in [
        serde_json::json!({"job": id, "target": "test"}),
        serde_json::json!({"job": id, "target": "test", "copies": 2}),
    ] {
        let add = axum::http::Request::post("/api/v1/queue")
            .header("content-type", "application/json")
            .header(
                "Plugin-Confirmation",
                dutchman_print::new_job_id().unwrap().repeat(2),
            )
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let (status, reply) = send(add).await;
        assert_eq!(status, 409, "{reply}");
    }
    let list = axum::http::Request::get("/api/v1/queue")
        .body(axum::body::Body::empty())
        .unwrap();
    let (_, queue) = send(list).await;
    assert!(!queue.to_string().contains(id), "{queue}");
}

/// Starts real OrcaSlicer G-code on the mock printer. See scripts/try-real-orcaslicer.sh.
#[tokio::test]
#[ignore = "needs files from a real slicer in DUTCHMAN_PRINT_REAL_ORCA_FILES"]
async fn real_orcaslicer_gcode_starts() {
    let folder = std::env::var_os("DUTCHMAN_PRINT_REAL_ORCA_FILES").unwrap();
    let mut tried = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let source = entry.unwrap().path();
        if source.extension().is_none_or(|e| e != "gcode") {
            continue;
        }
        tried += 1;
        let f = Fake::new().await;
        let mut config = f.config();
        config.printers[0].sliced_for = vec!["Generic Klipper Printer".into()];
        let b = Arc::new(Safety::new(Arc::new(Printers::new(config).unwrap())));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.gcode");
        std::fs::copy(&source, &path).unwrap();
        let limits = dutchman_print::ServerConfig::default().storage.zip;
        let kind = dutchman_print::upload::ModelKind::Gcode;
        dutchman_print::upload::check_model(kind, &path, &dir.path().join("scratch"), limits)
            .unwrap();
        let estimate = b
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap();
        cura::start(&b).await;
        assert_eq!(f.commands().await.len(), 1, "{}", source.display());
        assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
        eprintln!("{}: {estimate:?}", source.display());
    }
    assert!(tried > 0);
}
