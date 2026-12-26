//! Synthetic OctoPrint REST fixtures on test-owned loopback sockets.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::unreachable)]
#[path = "helpers/concurrent.rs"]
mod concurrent;
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;

#[path = "helpers/stalled_reply.rs"]
mod stalled_reply;
#[path = "helpers/synthetic_server.rs"]
mod synthetic_server;

use axum::{
    body::{Body, Bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use dutchman_print::{
    backend::{Backend, Error, JobState, Options, PrinterState},
    config::Config,
    octoprint::Client,
    printers::Printers,
    safety::Safety,
};
use serde_json::{json, Value};
use std::{
    future::Future as _,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, Notify};

struct Machine {
    pub optional: Option<(String, Option<Value>)>,
    replies: std::collections::HashMap<String, Value>,
    state: String,
    connection: Option<String>,
    flags: Option<Value>,
    name: Option<String>,
    origin: String,
    bytes: Vec<u8>,
    records: Vec<(Method, String, Bytes)>,
    auth: bool,
    bad_size: bool,
    selected_wrong: bool,
    lost: bool,
    stall_start: Option<bool>,
    conflict: bool,
    incomplete: bool,
    history: Value,
    profile: Value,
    block: bool,
    concurrent: bool,
    block_upload: bool,
    hold_start: bool,
    hold_controls: bool,
    hold_reply: bool,
    control_reply: Option<&'static str>,
    start_conflict: bool,
    missing: bool,
    progress: Value,
    wrong_path: bool,
    slow: bool,
    oversized: bool,
    delay: bool,
    transition: Option<(String, usize)>,
    external_history: Value,
    upload_lost: bool,
    delete_fails: bool,
    malformed_upload: bool,
}
struct Shared {
    machine: Mutex<Machine>,
    entered: Notify,
    release: Notify,
    polled: Notify,
}
struct Fake {
    shared: Arc<Shared>,
    url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}
use synthetic_server::Broken;
async fn handle(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path()
        .strip_prefix("/proxy")
        .unwrap_or_default()
        .to_owned();
    let body = axum::body::to_bytes(body, 201 << 20).await.unwrap();
    let mut m = shared.machine.lock().await;
    m.records
        .push((parts.method.clone(), path.clone(), body.clone()));

    if m.concurrent && parts.method != axum::http::Method::GET {
        drop(m);
        // Hold the first reply while the other future is polled, with a bounded wait.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        m = shared.machine.lock().await;
    }
    if let Some(reply) = m.replies.get(&path) {
        return axum::Json(reply.clone()).into_response();
    }
    if m.auth || parts.headers.get("x-api-key").is_none_or(|v| v != "secret") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if m.slow && path == "/api/job" {
        drop(m);
        std::future::pending::<()>().await;
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    if m.oversized && path == "/api/job" {
        return "x".repeat((1 << 20) + 1).into_response();
    }
    if m.missing && path == "/api/job" {
        return axum::Json(json!({})).into_response();
    }
    if parts.method == Method::POST
        && ((m.block && path == "/api/job") || (m.block_upload && path == "/api/files/local"))
    {
        m.block = false;
        m.block_upload = false;
        drop(m);
        shared.entered.notify_one();
        shared.release.notified().await;
        m = shared.machine.lock().await;
    }
    let file = |m: &Machine| json!({"name":m.name,"path":if m.wrong_path {Some(format!("other/{}",m.name.as_deref().unwrap_or_default()))}else{m.name.clone()},"origin":m.origin,"size":m.bytes.len() + usize::from(m.bad_size),"type":"machinecode","prints":{"last":m.history}});
    match (parts.method.as_str(), path.as_str()) {
        ("GET", "/api/connection") => axum::Json(json!({"current":{"state":m.connection.as_ref().unwrap_or(&m.state),"port":"SYNTHETIC","baudrate":115200,"printerProfile":"test"}})).into_response(),
        ("GET", "/api/printer") => {
            let flags = m.flags.clone().unwrap_or_else(|| json!({"operational":!matches!(m.state.as_str(),"Offline"|"Offline after error"|"Opening serial connection"),"printing":matches!(m.state.as_str(),"Printing"|"Printing from SD"),"paused":m.state=="Paused","pausing":m.state=="Pausing","cancelling":m.state=="Cancelling","error":m.state=="Error","ready":m.state=="Operational","closedOrError":matches!(m.state.as_str(),"Offline"|"Offline after error")}));
            axum::Json(controls::optional(json!({"state":{"text":m.state,"flags":flags},"temperature":{"tool0":{"actual":201.5},"bed":{"actual":59.0}}}), &m.optional)).into_response()
        }
        ("GET", "/api/job") => {
            if m.hold_start && m.state == "Starting" { shared.polled.notify_one(); }
            if let Some((state, remaining)) = m.transition.take() {
                if remaining == 0 {
                    m.state = state;
                    if m.state == "Operational" { m.history = json!({"date":1793059200.875,"success":false}); }
                } else { m.transition = Some((state, remaining - 1)); }
            }
            axum::Json(controls::optional(json!({"state":m.state,"job":{"file":file(&m)},"progress":m.progress}), &m.optional)).into_response()
        },
        ("GET", "/api/files") => {
            let mut files = vec![json!({"name":"external.gcode","path":"folder/external.gcode","origin":"local","prints":{"last":m.external_history}})];
            if m.name.is_some() { files.push(file(&m)); }
            axum::Json(json!({"files":files})).into_response()
        },
        ("DELETE", p) if p.starts_with("/api/files/local/") => {
            if m.delete_fails { return StatusCode::CONFLICT.into_response(); }
            m.name = None;
            m.bytes.clear();
            StatusCode::NO_CONTENT.into_response()
        },
        ("GET", "/api/version") => axum::Json(json!({"api":"0.1","server":"synthetic"})).into_response(),
        ("GET", "/api/printerprofiles") => axum::Json(json!({"profiles":{"test":m.profile}})).into_response(),
        ("POST", "/api/files/local") => {
            let text = std::str::from_utf8(&body).unwrap();
            let name = text.split("filename=\"").nth(1).unwrap().split('"').next().unwrap();
            m.name = Some(name.into());
            let data = text.split("Content-Type: application/octet-stream\r\n\r\n").nth(1).unwrap();
            m.bytes = data.split("\r\n--").next().unwrap().as_bytes().to_vec();
            if m.malformed_upload { return (StatusCode::CREATED, "invalid json").into_response(); }
            if m.upload_lost { return Response::new(Body::new(Broken)); }
            axum::response::Response::builder().status(201).header("Content-Type","application/json")
                .body(Body::from(json!({"done":!m.incomplete,"effectiveSelect":false,"effectivePrint":false}).to_string())).unwrap()
        }
        ("GET", p) if p.starts_with("/api/files/local/") => {
            if m.name.as_deref() != p.strip_prefix("/api/files/local/") {StatusCode::NOT_FOUND.into_response()}
            else {axum::Json(file(&m)).into_response()}
        }
        ("POST", p) if p.starts_with("/api/files/local/") => {
            let v: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v, json!({"command":"select","print":false}));
            if m.conflict {return StatusCode::CONFLICT.into_response();}
            if m.selected_wrong {m.name = Some("external.gcode".into());}
            StatusCode::NO_CONTENT.into_response()
        }
        ("POST", "/api/job") => {
            if m.conflict || m.start_conflict {return StatusCode::CONFLICT.into_response();}
            let value: Value = serde_json::from_slice(&body).unwrap();
            if m.hold_controls && value["command"] == "pause" { shared.polled.notify_one(); return StatusCode::NO_CONTENT.into_response(); }
            if m.delay {
                let (transition, final_state) = match value["command"].as_str().unwrap() {
                    "start" => ("Starting", "Printing"),
                    "cancel" => ("Cancelling", "Operational"),
                    "pause" if value["action"] == "pause" => ("Pausing", "Paused"),
                    "pause" => ("Resuming", "Printing"),
                    _ => unreachable!(),
                };
                m.state = transition.into();
                m.transition = Some((final_state.into(), 1));
                return StatusCode::NO_CONTENT.into_response();
            }
            match value["command"].as_str().unwrap() {
                "start" => {m.state = if m.hold_start { "Starting" } else { "Printing" }.into(); if let Some(partial) = m.stall_start { return stalled_reply::response(partial); }
if m.lost {return Response::new(Body::new(Broken));}},
                "pause" => match value["action"].as_str().unwrap() {"pause" => m.state="Paused".into(), "resume" => m.state="Printing".into(), _ => unreachable!()},
                "cancel" => {m.state="Operational".into(); m.history=json!({"date":1793059200.875,"success":false});},
                _ => unreachable!(),
            }
            match m.control_reply {
                Some("lost") => return Response::new(Body::new(Broken)),
                Some("stall") => return stalled_reply::response(false),
                Some("partial") => return stalled_reply::response(true),
                _ => {}
            }
            if m.hold_reply {
                m.hold_reply = false;
                drop(m);
                shared.entered.notify_one();
                shared.release.notified().await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
impl Fake {
    async fn new() -> Self {
        let listener = synthetic_server::listen().await;
        Self::with_listener(listener).await
    }
    async fn with_listener(listener: tokio::net::TcpListener) -> Self {
        let shared = Arc::new(Shared {
            machine: Mutex::new(Machine {
                replies: Default::default(),
                state: "Operational".into(),
                connection: None,
                flags: None,
                name: None,
                origin: "local".into(),
                bytes: vec![],
                optional: None,
                records: vec![],
                auth: false,
                bad_size: false,
                selected_wrong: false,
                lost: false,
                stall_start: None,
                conflict: false,
                incomplete: false,
                history: Value::Null,
                profile: json!({"id":"test","model":"Test model","volume":{"width":180,"depth":180,"height":180},"extruder":{"count":1,"nozzleDiameter":0.4},"heatedBed":true}),
                block: false,
                concurrent: false,
                block_upload: false,
                hold_start: false,
                hold_controls: false,
                hold_reply: false,
                control_reply: None,
                start_conflict: false,
                missing: false,
                progress: json!({"completion":25.0,"printTimeLeft":60}),
                wrong_path: false,
                slow: false,
                oversized: false,
                delay: false,
                transition: None,
                external_history: Value::Null,
                upload_lost: false,
                delete_fails: false,
                malformed_upload: false,
            }),
            entered: Notify::new(),
            release: Notify::new(),
            polled: Notify::new(),
        });
        let url = format!("http://{}/proxy/", listener.local_addr().unwrap());
        let app = Router::new().fallback(handle).with_state(shared.clone());
        let app = ipv6::check_host(app, &listener);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { shared, url, task }
    }
    fn config(&self) -> Config {
        let mut c:Config=toml::from_str("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='octoprint'\nid='test'\nname='Test printer'\nmodel='Test model'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'").unwrap();
        c.printers[0].url = Some(self.url.clone());
        c.printers[0].api_key = Some("secret".into());
        c.slicer.as_mut().unwrap().path = Some(env!("CARGO_BIN_EXE_dutchman-fake-slicer").into());
        c
    }
    async fn backend(&self, dir: &Path) -> Arc<Safety> {
        let input = input(dir);
        let b = Arc::new(Safety::new(Arc::new(Printers::new(self.config()).unwrap())));
        b.prepare("one", &input, "test", Options::default())
            .await
            .unwrap();
        b
    }
    async fn commands(&self) -> Vec<Value> {
        self.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|(method, path, _)| *method == Method::POST && path == "/api/job")
            .map(|(_, _, body)| serde_json::from_slice(body).unwrap())
            .collect()
    }
}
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
#[tokio::test]
async fn states_serial_connection_authentication_and_optional_values() {
    let f = Fake::new().await;
    let client = Client::new(f.config().printers.remove(0)).unwrap();
    for (state, expected) in [
        ("Operational", PrinterState::Idle),
        ("Printing", PrinterState::Printing),
        ("Pausing", PrinterState::Printing),
        ("Cancelling", PrinterState::Printing),
        ("Starting", PrinterState::Printing),
        ("Starting print from SD", PrinterState::Printing),
        ("Resuming", PrinterState::Printing),
        ("Finishing", PrinterState::Printing),
        ("Printing from SD", PrinterState::Printing),
        ("Sending file to SD", PrinterState::Busy),
        ("Starting to send file to SD", PrinterState::Busy),
        ("Transferring file to SD", PrinterState::Busy),
        ("Transferring file to printer", PrinterState::Busy),
        ("Connecting", PrinterState::Busy),
        ("Detecting", PrinterState::Busy),
        ("Detecting serial port", PrinterState::Busy),
        ("Detecting baudrate", PrinterState::Busy),
        ("Paused", PrinterState::Paused),
        ("Error", PrinterState::Error),
        ("Offline", PrinterState::Offline),
        ("Offline after error", PrinterState::Error),
        ("Opening serial connection", PrinterState::Busy),
        ("Future", PrinterState::Offline),
    ] {
        f.shared.machine.lock().await.state = state.into();
        let snapshot = client.snapshot().await.unwrap();
        assert_eq!(snapshot.printer.state, expected, "{state}");
        if expected != PrinterState::Idle {
            assert!(
                dutchman_print::octoprint::ready(&snapshot).is_err(),
                "{state}"
            );
        }
    }
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "Printing".into();
        m.name = Some("synthetic.gcode".into());
    }
    let p = client.snapshot().await.unwrap().printer;
    assert_eq!(p.progress, Some(0.25));
    assert_eq!(p.seconds_left, Some(60));
    assert_eq!(p.nozzle_temperature, Some(201.5));
    assert_eq!(p.job_name.as_deref(), Some("synthetic.gcode"));
    f.shared.machine.lock().await.progress = json!({"completion":null,"printTimeLeft":null});
    assert_eq!(client.snapshot().await.unwrap().printer.progress, None);
    f.shared.machine.lock().await.auth = true;
    assert!(matches!(
        client.snapshot().await,
        Err(dutchman_print::backend::Error::Authentication)
    ));
    let raw = Printers::new(f.config()).unwrap();
    let report = serde_json::to_string(&raw.printers().await.unwrap()).unwrap();
    assert!(!report.contains("secret"));
    assert!(!report.contains(&f.url));
    assert!(report.contains("Authentication failed"));
}
#[tokio::test]
async fn start_stages_without_print_then_explicit_controls_and_completion_need_clearance() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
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
    let commands = f.commands().await;
    assert_eq!(
        commands,
        vec![
            json!({"command":"start"}),
            json!({"command":"pause","action":"pause"}),
            json!({"command":"pause","action":"resume"})
        ]
    );
    let m = f.shared.machine.lock().await;
    let upload = m
        .records
        .iter()
        .find(|(method, path, _)| *method == Method::POST && path == "/api/files/local")
        .unwrap();
    let body = std::str::from_utf8(&upload.2).unwrap();
    assert!(body.contains("name=\"print\"\r\n\r\nfalse"));
    assert!(body.contains("name=\"select\"\r\n\r\nfalse"));
    drop(m);
    f.shared.machine.lock().await.state = "Finishing".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert_eq!(
        b.printers().await.unwrap()[0].detail.as_deref(),
        Some("Finishing")
    );
    f.shared.machine.lock().await.state = "Operational".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.history = json!({"date":1793059200.875,"success":true});
    assert_eq!(b.job("one").await.unwrap().state, JobState::Done);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    b.clear("test").await.unwrap();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
}
#[tokio::test]
async fn validation_conflicts_selection_and_changed_review_never_start() {
    // Independent fixtures overlap reconciliation waits, with at most four slicers.
    let mut cases = tokio::task::JoinSet::new();
    for mode in [
        "size",
        "incomplete",
        "selection",
        "conflict",
        "profile",
        "bytes",
        "serial",
        "missing",
        "unknown",
        "slot",
    ] {
        if cases.len() == 4 {
            cases.join_next().await.unwrap().unwrap();
        }
        cases.spawn(async move {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let b = f.backend(dir.path()).await;
            b.clear("test").await.unwrap();
            {
                let mut m = f.shared.machine.lock().await;
                match mode {
                    "size" => m.bad_size = true,
                    "incomplete" => m.incomplete = true,
                    "selection" => m.selected_wrong = true,
                    "conflict" => m.conflict = true,
                    "profile" => m.profile["volume"]["width"] = json!(200),
                    "bytes" => std::fs::write(dir.path().join("sliced.gcode"), b"G28\n").unwrap(),
                    "serial" => m.state = "Offline".into(),
                    "missing" => m.missing = true,
                    "unknown" => m.state = "Future".into(),
                    "slot" => m.profile["extruder"]["count"] = json!(2),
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
async fn lost_start_is_reconciled_once_and_other_live_jobs_are_never_controlled() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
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
    for origin in ["sdcard", "local"] {
        {
            let mut m = f.shared.machine.lock().await;
            m.origin = origin.into();
            if origin == "local" {
                m.name = Some("external.gcode".into());
            }
        }
        assert!(b.pause("test").await.is_err());
        assert!(b.cancel("one").await.is_err());
    }
    assert_eq!(f.commands().await.len(), 1);
}
#[tokio::test]
async fn stop_during_pending_start_cancels_only_the_confirmed_job() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.block = true;
    let start = tokio::spawn({
        let b = b.clone();
        async move { b.start("one").await }
    });
    f.shared.entered.notified().await;
    let cancel = b.cancel("one");
    tokio::pin!(cancel);
    // Poll until cancellation has registered the stop and is waiting on Start's lock.
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(cancel.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    f.shared.release.notify_one();
    let (started, cancelled) = tokio::join!(start, cancel);
    assert_eq!(started.unwrap().unwrap().state, JobState::Cancelled);
    assert_eq!(cancelled.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![json!({"command":"start"}), json!({"command":"cancel"})]
    );
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
}
#[tokio::test]
async fn stale_history_and_failed_outcomes_remain_distinct() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    f.shared.machine.lock().await.history = json!({"date":1793059200.125,"success":true});
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    f.shared.machine.lock().await.state = "Operational".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.history = json!({"date":1793059200.875,"success":false});
    assert_eq!(b.job("one").await.unwrap().state, JobState::Failed);
    assert!(b.resume("test").await.is_err());
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
}

#[test]
fn config_accepts_https_and_base_paths_and_refuses_secret_or_ambiguous_urls() {
    let mut p = dutchman_print::config::Printer {
        api_key: Some("secret".into()),
        ..Default::default()
    };
    for url in ["http://127.0.0.1:5000", "https://127.0.0.1/proxy/path/"] {
        p.url = Some(url.into());
        assert!(dutchman_print::octoprint::validate(&p).is_ok());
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
        let error = dutchman_print::octoprint::validate(&p).unwrap_err();
        assert!(!error.contains("secret"));
    }
    p.url = Some("https://127.0.0.1".into());
    p.username = Some("maker".into());
    assert!(dutchman_print::octoprint::validate(&p).is_err());
    p.username = None;
    p.cert_sha256 = Some("0".repeat(64));
    assert!(dutchman_print::octoprint::validate(&p).is_err());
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
async fn lost_start_checkpoint_survives_restart_without_repeating_start() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let path = dir.path().join("jobs.json");
    let raw = Printers::new(f.config()).unwrap().with_store(path.clone());
    raw.prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    f.shared.machine.lock().await.lost = true;
    assert!(raw.start("one").await.is_err());
    let restored = Printers::new(f.config()).unwrap();
    restored.restore_jobs(&path).await.unwrap();
    assert_eq!(restored.job("one").await.unwrap().state, JobState::Printing);
    assert!(restored.start("one").await.is_err());
    assert_eq!(f.commands().await.len(), 1);
    let state = std::fs::read_to_string(path).unwrap();
    assert!(!state.contains("secret"));
    assert!(!state.contains(&f.url));
}

#[tokio::test]
async fn unknown_or_contradictory_resume_telemetry_never_moves_the_printer() {
    for mode in [
        "unknown",
        "missing",
        "flags",
        "connection",
        "not_operational",
        "contradictory_flags",
    ] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        b.pause("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "unknown" => m.state = "Future".into(),
                "missing" => m.missing = true,
                "flags" => m.flags = Some(json!({"operational":true})),
                "connection" => m.connection = Some("Printing".into()),
                "not_operational" | "contradictory_flags" => {
                    m.flags = Some(json!({
                        "operational":mode != "not_operational", "paused":true,
                        "printing":mode == "contradictory_flags", "pausing":false,
                        "cancelling":false,"error":false,"closedOrError":false,"ready":true
                    }))
                }
                _ => unreachable!(),
            }
        }
        assert!(b.resume("test").await.is_err());
        assert_eq!(f.commands().await.len(), 2);
    }
}

#[tokio::test]
async fn api_machine_routes_require_fresh_confirmation_before_backend_commands() {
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
    let issue_start = || {
        axum::http::Request::builder()
            .method("POST")
            .uri("/api/v1/confirmations")
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"action":"start","printer":"test","job":"one"}).to_string(),
            ))
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(issue_start()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    api_action(&app, "clear", None, 1).await;
    f.shared.machine.lock().await.profile["extruder"]["nozzleDiameter"] = json!(0.6);
    let response = app.clone().oneshot(issue_start()).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("0.4") && text.contains("0.6"));
    f.shared.machine.lock().await.profile["extruder"]["nozzleDiameter"] = json!(0.4);
    f.shared.machine.lock().await.flags = Some(json!({"operational":true}));
    assert_eq!(
        app.clone().oneshot(issue_start()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    f.shared.machine.lock().await.flags = None;
    api_action(&app, "clear", None, 6).await;
    api_action(&app, "start", Some("one"), 2).await;
    api_action(&app, "pause", None, 3).await;
    api_action(&app, "resume", None, 4).await;
    api_action(&app, "cancel", Some("one"), 5).await;
    assert_eq!(f.commands().await.len(), 4);
}

#[tokio::test]
async fn job_conflict_consumes_the_attempt_and_is_not_retried() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.start_conflict = true;
    assert!(b.start("one").await.is_err());
    f.shared.machine.lock().await.start_conflict = false;
    b.clear("test").await.unwrap();
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("already attempted"));
    assert_eq!(f.commands().await.len(), 1);
}

#[tokio::test]
async fn stop_during_upload_is_applied_after_the_matching_start() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.block_upload = true;
    let start = tokio::spawn({
        let b = b.clone();
        async move { b.start("one").await }
    });
    f.shared.entered.notified().await;
    let cancel = b.cancel("one");
    tokio::pin!(cancel);
    // Poll until cancellation has registered the stop and is waiting on Start's lock.
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(cancel.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    f.shared.release.notify_one();
    let (started, cancelled) = tokio::join!(start, cancel);
    assert_eq!(started.unwrap().unwrap().state, JobState::Cancelled);
    assert_eq!(cancelled.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![json!({"command":"start"}), json!({"command":"cancel"})]
    );
}

#[tokio::test]
async fn orcaslicer_selection_exports_text_gcode_for_octoprint() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let presets = root.join("presets");
    for (category, name) in [
        ("machine", "Machine"),
        ("process", "Draft"),
        ("filament", "PLA"),
    ] {
        let folder = presets.join("user/default").join(category);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("preset.json"), json!({"name":name}).to_string()).unwrap();
    }
    let input = slicer_fixture::input(&root, |input| {
        vec![
            format!("--datadir={}", presets.display()),
            format!(
                "--load-filaments={}",
                presets.join("user/default/filament/preset.json").display()
            ),
            format!(
                "--load-settings={};{}",
                presets.join("user/default/machine/preset.json").display(),
                presets.join("user/default/process/preset.json").display()
            ),
            "--slice=0".into(),
            "--export-3mf=sliced.3mf".into(),
            format!("--outputdir={}", root.display()),
            input.display().to_string(),
        ]
    });
    let mut config = f.config();
    let slicer = config.slicer.as_mut().unwrap();
    slicer.kind = "orcaslicer".into();
    slicer.datadir = Some(presets);
    let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
    assert_eq!(
        b.prepare("one", &input, "test", Options::default())
            .await
            .unwrap()
            .seconds,
        Some(123)
    );
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    let m = f.shared.machine.lock().await;
    assert!(m.bytes.starts_with(b"; nozzle_diameter"));
    assert!(!m.bytes.contains(&0));
    assert!(m.name.as_ref().unwrap().ends_with(".gcode"));
}

#[tokio::test]
async fn input_and_profile_mismatches_name_the_refusal() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    std::fs::write(dir.path().join("input.3mf"), b"changed").unwrap();
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("Prepared file or printer changed"));
    for (field, label) in [
        ("printer", "printer"),
        ("print", "print"),
        ("material", "material"),
    ] {
        let mut options = Options::default();
        match field {
            "printer" => options.printer_profile = Some("Wrong model or nozzle".into()),
            "print" => options.print_profile = Some("Wrong plate".into()),
            _ => options.filament_profile = Some("Wrong material".into()),
        }
        let error = b
            .prepare("two", &dir.path().join("input.3mf"), "test", options)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(label));
        assert!(error.contains("profile differs"));
    }
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn identical_basename_in_another_folder_is_not_the_tracked_job() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    f.shared.machine.lock().await.wrong_path = true;
    assert!(b.pause("test").await.is_err());
    assert!(b.cancel("one").await.is_err());
    assert_eq!(f.commands().await.len(), 1);
}

#[tokio::test]
async fn stale_and_oversized_telemetry_blocks_readiness() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.oversized = true;
    assert!(b.start("one").await.is_err());
    assert!(f.commands().await.is_empty());
    {
        let mut m = f.shared.machine.lock().await;
        m.oversized = false;
        m.slow = true;
    }
    let client = Client::new(f.config().printers.remove(0)).unwrap();
    let began = std::time::Instant::now();
    assert!(client.snapshot().await.is_err());
    assert!(began.elapsed() < std::time::Duration::from_secs(10));
}

#[tokio::test]
async fn delayed_transitions_are_polled_without_repeating_commands() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.delay = true;
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(f.commands().await.len(), 4);
}

#[tokio::test]
async fn fractional_history_orders_results_within_the_same_second() {
    for success in [true, false] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        f.shared.machine.lock().await.history = json!({"date":1793059200.5,"success":true});
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        f.shared.machine.lock().await.state = "Operational".into();
        for date in [
            json!(1793059200.25),
            json!(1793059200.5),
            Value::Null,
            json!("1793059200.75"),
        ] {
            f.shared.machine.lock().await.history = json!({"date":date,"success":success});
            assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
        }
        let history = json!({"date":1793059200.75,"success":success});
        assert!(history["date"].as_u64().is_none());
        f.shared.machine.lock().await.history = history;
        assert_eq!(
            b.job("one").await.unwrap().state,
            if success {
                JobState::Done
            } else {
                JobState::Failed
            }
        );
    }
}

#[tokio::test]
async fn flags_precede_text_but_inconsistent_text_cannot_authorize_start() {
    let f = Fake::new().await;
    let client = Client::new(f.config().printers.remove(0)).unwrap();
    for (key, expected) in [
        ("printing", PrinterState::Printing),
        ("pausing", PrinterState::Printing),
        ("cancelling", PrinterState::Printing),
        ("paused", PrinterState::Paused),
        ("error", PrinterState::Error),
        ("closedOrError", PrinterState::Offline),
    ] {
        let mut flags = json!({"operational":true,"printing":false,"pausing":false,"cancelling":false,"paused":false,"error":false,"closedOrError":false,"ready":true});
        flags[key] = json!(true);
        f.shared.machine.lock().await.flags = Some(flags);
        let snapshot = client.snapshot().await.unwrap();
        assert_eq!(snapshot.printer.state, expected, "{key}");
        assert!(dutchman_print::octoprint::ready(&snapshot).is_err());
    }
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
async fn history_on_any_file_or_polled_activity_withdraws_clearance() {
    for mode in ["history", "identity", "state"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        assert_eq!(b.printer("test").await.unwrap().needs_clearing, Some(false));
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "history" => m.external_history = json!({"date":1793059200.75,"success":true}),
                "identity" => m.name = Some("external.gcode".into()),
                _ => m.state = "Printing".into(),
            }
        }
        b.printer("test").await.unwrap();
        f.shared.machine.lock().await.state = "Operational".into();
        assert_eq!(b.printer("test").await.unwrap().needs_clearing, Some(true));
        assert!(b.start("one").await.is_err());
        assert!(f.commands().await.is_empty());
        b.clear("test").await.unwrap();
        assert_eq!(b.printer("test").await.unwrap().needs_clearing, Some(false));
    }
}

#[tokio::test]
async fn failed_or_uncertain_upload_is_deleted_before_returning() {
    for mode in ["incomplete", "lost", "size", "cleanup"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            m.incomplete = mode == "incomplete" || mode == "cleanup";
            m.upload_lost = mode == "lost";
            m.bad_size = mode == "size";
            m.delete_fails = mode == "cleanup";
        }
        let error = b.start("one").await.unwrap_err().to_string();
        let m = f.shared.machine.lock().await;
        assert!(m
            .records
            .iter()
            .any(|(method, path, _)| *method == Method::DELETE
                && path.starts_with("/api/files/local/")));
        assert_eq!(m.name.is_none(), mode != "cleanup");
        if mode == "cleanup" {
            assert!(error.contains("cleanup is unconfirmed"));
        }
        drop(m);
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn octoprint_nozzle_must_match_sliced_gcode_without_override() {
    {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        std::fs::write(dir.path().join("mode"), "missing").unwrap();
        let raw = Printers::new(f.config()).unwrap();
        assert!(raw
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("nozzle diameter is missing"));
        assert!(f.commands().await.is_empty());
    }
    for nozzle in [json!(0.6), Value::Null] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        f.shared.machine.lock().await.profile["extruder"]["nozzleDiameter"] = nozzle.clone();
        let raw = Printers::new(f.config()).unwrap();
        let error = raw
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("nozzle"));
        if !nozzle.is_null() {
            assert!(error.contains("0.4") && error.contains("0.6"));
        }
        assert!(f.commands().await.is_empty());
    }
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.profile["extruder"]["nozzleDiameter"] = json!(0.6);
    let error = b.start("one").await.unwrap_err().to_string();
    assert!(error.contains("0.4") && error.contains("0.6"));
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(method, path, _)| *method == Method::POST && path == "/api/files/local"));
}

#[tokio::test]
async fn background_polling_remembers_activity_after_return_to_idle() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = Arc::new(
        Safety::new(Arc::new(Printers::new(f.config()).unwrap())).timing(
            Arc::new(dutchman_print::simulated::SystemClock::default()),
            std::time::Duration::from_secs(1),
            std::time::Duration::from_secs(60),
        ),
    );
    b.prepare("one", &input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    b.clear("test").await.unwrap();
    let before = {
        let mut m = f.shared.machine.lock().await;
        m.state = "Printing".into();
        m.records
            .iter()
            .filter(|(_, path, _)| path == "/api/files")
            .count()
    };
    b.monitor();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let seen = f
                .shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|(_, path, _)| path == "/api/files")
                .count();
            if seen > before {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.shared.machine.lock().await.state = "Operational".into();
    assert_eq!(b.printer("test").await.unwrap().needs_clearing, Some(true));
    assert!(b.start("one").await.is_err());
    assert!(f.commands().await.is_empty());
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
                m.block_upload = true;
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
        let backend = f.backend(dir.path()).await;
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
async fn printer_stop_external_file_and_cleanup_terminal_outcomes() {
    let f = Fake::new().await;
    let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    {
        let mut m = f.shared.machine.lock().await;
        m.name = Some("external.gcode".into());
        m.state = "Printing".into();
    }
    assert!(b
        .stop("test", "local/replaced.gcode", "external.gcode", None)
        .await
        .is_err());
    assert!(f.commands().await.is_empty());
    let live = b.printer("test").await.unwrap();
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
    assert_eq!(f.commands().await, vec![json!({"command":"cancel"})]);
    assert!(!f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|(m, _, _)| *m == Method::DELETE));
    for success in [true, false] {
        for failure in [true, false] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let b = f.backend(dir.path()).await;
            b.clear("test").await.unwrap();
            b.start("one").await.unwrap();
            {
                let mut m = f.shared.machine.lock().await;
                m.state = "Operational".into();
                m.history = json!({"date":1793059201.5,"success":success});
                m.delete_fails = failure;
            }
            let j = b.job("one").await.unwrap();
            assert_eq!(
                j.state,
                if success {
                    JobState::Done
                } else {
                    JobState::Failed
                }
            );
            // A status read never deletes printer files: the staged file stays until an
            // explicit action (here, forgetting the finished job) removes it.
            assert_eq!(j.detail, None);
            let deletes = |m: &Machine| {
                m.records
                    .iter()
                    .filter(|(method, path, _)| {
                        *method == Method::DELETE && path.starts_with("/api/files/local/dutchman-")
                    })
                    .count()
            };
            assert_eq!(deletes(&*f.shared.machine.lock().await), 0);
            b.forget("one").await.unwrap();
            let m = f.shared.machine.lock().await;
            assert_eq!(deletes(&m), 1);
            // The file is gone only when the printer accepted the delete.
            assert_eq!(m.name.is_some(), failure);
        }
    }
}

#[tokio::test]
async fn uploaded_ready_file_is_cleaned_on_cancel_or_forget() {
    for forget in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.block_upload = true;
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
        f.shared.machine.lock().await.profile["extruder"]["nozzleDiameter"] = json!(0.6);
        f.shared.release.notify_one();
        assert!(start.await.unwrap().is_err());
        assert!(f.shared.machine.lock().await.name.is_some());
        assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
        if forget {
            b.forget("one").await.unwrap();
        } else {
            assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
        }
        let m = f.shared.machine.lock().await;
        assert!(m.name.is_none());
        assert_eq!(
            m.records
                .iter()
                .filter(|(method, path, _)| *method == Method::DELETE
                    && path.starts_with("/api/files/local/dutchman-"))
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
        .all(|(method, _, _)| *method == axum::http::Method::GET));
    backend.shutdown().await.unwrap();
}

#[tokio::test]
async fn file_history_caps_and_missing_identity_refuse_fresh_status() {
    let fake = Fake::new().await;
    let client = Client::new(fake.config().printers.remove(0)).unwrap();
    let mut deep = json!({});
    for _ in 0..34 {
        deep = json!({"children":[deep]});
    }
    let cases = [
        json!({}),
        json!({"files":vec![json!({});5001]}),
        json!({"files":[{"children":vec![json!({});5001]}]}),
        json!({"files":[deep]}),
        json!({"files":[{"prints":{"last":{"date":1}},"origin":"local"}]}),
        json!({"files":[{"prints":{"last":{"date":1}},"path":"a.gcode"}]}),
    ];
    for reply in cases {
        fake.shared
            .machine
            .lock()
            .await
            .replies
            .insert("/api/files".into(), reply);
        assert!(matches!(
            client.snapshot().await,
            Err(dutchman_print::backend::Error::Unavailable)
        ));
    }
    fake.shared.machine.lock().await.replies.insert(
        "/api/files".into(),
        json!({"files":[{"name":"a.gcode","origin":"local","print":{"last":{"date":1.25}}}]}),
    );
    assert_eq!(
        client.snapshot().await.unwrap().printer.needs_clearing,
        Some(false)
    );
    assert!(fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|(method, _, _)| *method == Method::GET));
}

#[tokio::test]
async fn review_refusals_and_invalid_upload_send_no_machine_commands() {
    let fake = Fake::new().await;
    let client = Client::new(fake.config().printers.remove(0)).unwrap();
    let snapshot = client.snapshot().await.unwrap();
    let profile = fake.shared.machine.lock().await.profile.clone();
    for (reply, message) in [
        (json!({}), "OctoPrint printer profile is missing. Review its configuration."),
        (json!({"profiles":{"test":{}}}), "OctoPrint connection, build volume, nozzle, or server version is missing. Review its configuration."),
        (json!({"profiles":{"test":{"id":"test","volume":{"width":180,"depth":180,"height":180},"extruder":{"nozzleDiameter":0.4,"count":2}}}}), "Material slot assignments are unresolved. Use a reviewed single-extruder printer."),
    ] {
        fake.shared.machine.lock().await.replies.insert("/api/printerprofiles".into(), reply);
        assert!(matches!(client.review(&snapshot).await, Err(Error::Refused(actual)) if actual == message));
    }
    fake.shared.machine.lock().await.replies.insert(
        "/api/printerprofiles".into(),
        json!({"profiles":{"test":profile}}),
    );
    let mut missing_identity = client.snapshot().await.unwrap();
    missing_identity.connection = json!({"current":{}});
    assert!(
        matches!(client.review(&missing_identity).await, Err(Error::Refused(actual)) if actual == "OctoPrint printer identity is missing. Review its connection and profile.")
    );
    for name in ["../a.gcode", "a_b.gcode", "a\r\n.gcode"] {
        assert!(matches!(
            client.upload(name, b"synthetic").await,
            Err(Error::Unavailable)
        ));
    }
    assert!(fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|(method, _, _)| *method == Method::GET));
    assert_eq!(
        client.offline(&Error::Authentication).detail.as_deref(),
        Some("Authentication failed. Check OctoPrint API key permissions.")
    );
}

#[tokio::test]
async fn transport_refusals_and_incomplete_telemetry_remain_errors() {
    use dutchman_print::backend::Error;
    let fake = Fake::new().await;
    let client = Client::new(fake.config().printers.remove(0)).unwrap();
    assert!(matches!(
        client.json("/missing").await,
        Err(Error::Unavailable)
    ));
    assert!(matches!(client.command("/missing", json!({})).await,
        Err(Error::Refused(message)) if message == "OctoPrint refused the command. Read fresh status before another action."));
    fake.shared.machine.lock().await.delete_fails = true;
    assert!(matches!(
        client.delete("synthetic.gcode").await,
        Err(Error::Unavailable)
    ));
    // A syntactically valid response still needs explicit upload validation.
    fake.shared
        .machine
        .lock()
        .await
        .replies
        .insert("/api/files/local".into(), json!({}));
    assert!(
        matches!(client.upload("synthetic.gcode", b"synthetic").await,
        Err(Error::Refused(message)) if message == "OctoPrint upload validation failed. Read status and inspect storage.")
    );
    fake.shared
        .machine
        .lock()
        .await
        .replies
        .insert("/api/job".into(), json!({"state":null}));
    assert!(matches!(client.snapshot().await, Err(Error::Unavailable)));
    assert!(fake.commands().await.is_empty());
}

#[tokio::test]
async fn ipv6_literal_status_read() {
    let Some(listener) = ipv6::listener().await else {
        return;
    };
    let f = Fake::with_listener(listener).await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
}

#[tokio::test]
async fn malformed_upload_reply_requires_storage_inspection() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.malformed_upload = true;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    assert!(matches!(c.upload("part.gcode", b"G28").await,
        Err(dutchman_print::backend::Error::Refused(message)) if message == "OctoPrint upload validation failed. Read status and inspect storage."));
    let m = f.shared.machine.lock().await;
    assert_eq!(m.records.len(), 1);
    assert_eq!(m.records[0].0, Method::POST);
    assert_eq!(m.name.as_deref(), Some("part.gcode"));
}

#[tokio::test]
async fn external_stop_rechecks_execution_before_sending_cancel() {
    let f = Fake::new().await;
    let b = Printers::new(f.config()).unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.name = Some("external.gcode".into());
        m.state = "Printing".into();
        // First status agrees with the caller; the pre-command status has changed.
        m.transition = Some(("Operational".into(), 1));
    }
    let error = b
        .stop(
            "test",
            "local/external.gcode",
            "external.gcode",
            Some("external.gcode"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "The live job changed. Confirm Stop again."
    );
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn external_stop_encodes_file_components() {
    let f = Fake::new().await;
    let b = Printers::new(f.config()).unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.name = Some("part space.gcode".into());
        m.state = "Printing".into();
        m.replies.insert(
            "/api/files/local/part%20space.gcode".into(),
            json!({"prints":{"last":{"date":1793059200.0,"success":false}}}),
        );
    }
    // A static historical reply cannot confirm a new cancellation. Test the fresh
    // execution guard after the encoded metadata read instead of waiting for it.
    f.shared.machine.lock().await.transition = Some(("Operational".into(), 1));
    let error = b
        .stop(
            "test",
            "local/part space.gcode",
            "part space.gcode",
            Some("part space.gcode"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "The live job changed. Confirm Stop again."
    );
    let m = f.shared.machine.lock().await;
    assert!(m
        .records
        .iter()
        .any(|(method, path, _)| *method == Method::GET
            && path == "/api/files/local/part%20space.gcode"));
    assert!(!m
        .records
        .iter()
        .any(|(method, _, _)| *method == Method::POST));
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
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
}

#[tokio::test]
async fn simultaneous_starts_send_exactly_one_command() {
    {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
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
        let b = f.backend(dir.path()).await;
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
async fn stop_precedes_held_octoprint_start_pause_and_resume_replies() {
    use std::time::Duration;
    use tokio::time::timeout;
    for operation in ["start", "pause", "resume"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        if operation != "start" {
            b.start("one").await.unwrap();
        }
        if operation == "resume" {
            b.pause("test").await.unwrap();
        }
        f.shared.machine.lock().await.hold_reply = true;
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
                .filter(|v| v["command"] == "cancel")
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
            commands.iter().filter(|v| v["command"] == "start").count(),
            1
        );
        assert_eq!(
            commands.iter().filter(|v| v["command"] == "cancel").count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["command"] == "pause" && v["action"] == "pause")
                .count(),
            usize::from(operation != "start")
        );
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["command"] == "pause" && v["action"] == "resume")
                .count(),
            usize::from(operation == "resume")
        );
    }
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
                    "Operational"
                } else {
                    "Printing"
                }
                .into();
                if live == "offline" {
                    m.state = "Offline".into();
                }
                if live == "idle" {
                    m.name = None;
                }
                if live == "other" {
                    m.name = Some("external.gcode".into());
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

/// Exercise the same HTTP shutdown boundary used by the executable.
#[tokio::test]
async fn service_shutdown_preserves_jobs_and_lets_cancel_finish() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::time::timeout;
    for moment in [
        "idle",
        "upload",
        "start_reply",
        "pause_reply",
        "cancel_reply",
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("jobs.json");
        let raw = Arc::new(
            Printers::new(fake.config())
                .unwrap()
                .with_store(state.clone()),
        );
        let backend = Arc::new(Safety::new(raw.clone()));
        backend
            .prepare("one", &input(dir.path()), "test", Options::default())
            .await
            .unwrap();
        backend.clear("test").await.unwrap();
        if matches!(moment, "pause_reply" | "cancel_reply") {
            backend.start("one").await.unwrap();
        }
        {
            let mut machine = fake.shared.machine.lock().await;
            machine.block_upload = moment == "upload";
            machine.block = matches!(moment, "start_reply" | "pause_reply" | "cancel_reply");
        }
        let app = Router::new().route(
            "/action",
            axum::routing::post({
                let backend = backend.clone();
                move || {
                    let backend = backend.clone();
                    async move {
                        if moment == "pause_reply" {
                            let _ = backend.pause("test").await;
                        } else if moment == "cancel_reply" {
                            let _ = backend.cancel("one").await;
                        } else {
                            let result = backend.start("one").await;
                            eprintln!("{moment}: start -> {result:?}");
                        }
                        StatusCode::OK
                    }
                }
            }),
        );
        let listener = synthetic_server::listen().await;
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn({
            let backend = backend.clone();
            async move {
                dutchman_print::service::serve_until(listener, app, backend.as_ref(), async {
                    let _ = stopped.await;
                })
                .await
            }
        });
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        if moment != "idle" {
            socket.write_all(b"POST /action HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            timeout(Duration::from_secs(15), fake.shared.entered.notified())
                .await
                .unwrap_or_else(|_| panic!("{moment}: the command never reached the printer"));
        }
        let before = fake.commands().await;
        stop.send(()).unwrap();
        if moment == "cancel_reply" {
            // A Cancel in flight must get its answer while the service stops.
            fake.shared.machine.lock().await.block = false;
            fake.shared.release.notify_one();
        }
        // Draining waits up to five seconds for requests that cannot finish, inside the
        // six-second shutdown limit.
        timeout(Duration::from_secs(8), server)
            .await
            .unwrap_or_else(|_| panic!("{moment}: the service did not stop within its limit"))
            .unwrap()
            .unwrap();
        if moment != "cancel_reply" {
            // Shutdown itself sent nothing to the printer.
            assert_eq!(fake.commands().await, before, "{moment}");
            let mut machine = fake.shared.machine.lock().await;
            machine.block_upload = false;
            machine.block = false;
            drop(machine);
            fake.shared.release.notify_one();
        }
        if moment != "idle" {
            let mut response = Vec::new();
            timeout(Duration::from_secs(15), socket.read_to_end(&mut response))
                .await
                .unwrap()
                .unwrap();
            assert!(
                String::from_utf8_lossy(&response).contains("200 OK"),
                "{moment}"
            );
        }
        raw.save(&state).await.unwrap();
        let restored = Printers::new(fake.config()).unwrap();
        restored.restore(&state).await.unwrap();
        let replay = dir.path().join("reloaded.json");
        restored.save(&replay).await.unwrap();
        let saved: Value = serde_json::from_slice(&tokio::fs::read(&state).await.unwrap()).unwrap();
        let reloaded: Value =
            serde_json::from_slice(&tokio::fs::read(replay).await.unwrap()).unwrap();
        assert_eq!(saved, reloaded, "{moment}");
        assert!(saved.as_object().unwrap().contains_key("one"), "{moment}");
    }
}

#[tokio::test]
async fn lost_start_preserves_exact_message() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = f.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert_eq!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    for origin in ["sdcard", "local"] {
        {
            let mut m = f.shared.machine.lock().await;
            m.origin = origin.into();
            if origin == "local" {
                m.name = Some("external.gcode".into());
            }
        }
        assert!(b.pause("test").await.is_err());
        assert!(b.cancel("one").await.is_err());
    }
    assert_eq!(f.commands().await.len(), 1);
}

#[tokio::test]
async fn optional_status_leaves_never_hide_a_printing_printer() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "Printing".into();
        m.name = Some("external.gcode".into());
    }
    for (pointer, field) in [
        ("/temperature/tool0/actual", "nozzle_temperature"),
        ("/temperature/bed/actual", "bed_temperature"),
        ("/progress/completion", "progress"),
        ("/progress/printTimeLeft", "seconds_left"),
        ("/job/file/name", "job_name"),
        ("/job/file/path", "job_path"),
    ] {
        for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
            f.shared.machine.lock().await.optional = Some((pointer.into(), replacement));
            controls::optional_list(f.config(), field).await;
        }
    }
}

#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.name = Some("external.gcode".into());
            m.state = "Printing".into();
        }
        let (dir, app) = controls::stop_app(f.config(), file);
        controls::confirmed_stop(&app, "test").await;
        assert_eq!(f.commands().await, vec![json!({"command":"cancel"})]);
        controls::unchanged(dir.path(), file);
    }
}

#[path = "helpers/recovery_service.rs"]
mod recovery_service;
#[cfg(unix)]
#[path = "helpers/stop_then_load.rs"]
mod stop_then_load;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_job_is_not_revived_when_saved_files_load_late() {
    stop_then_load::check("octoprint").await;
}

#[path = "helpers/unreadable_controls.rs"]
mod unreadable_controls;

#[tokio::test]
async fn unreadable_saved_files_allow_only_stop_and_require_fresh_start_review() {
    unreadable_controls::check().await;
}

// Exercise the public safety wrapper as well as the wire boundary: a refusal
// must not acquire a terminal history record or invalidate bed clearance.
async fn control_action(
    backend: &Safety,
    action: &str,
    live: &dutchman_print::backend::Printer,
) -> Result<(), dutchman_print::backend::Error> {
    match action {
        "stop" => backend
            .stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            )
            .await
            .map(|_| ()),
        "cancel" => backend.cancel("one").await.map(|_| ()),
        "pause" => backend.pause("test").await.map(|_| ()),
        "resume" => backend.resume("test").await.map(|_| ()),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn controls_not_sent_preserve_history_and_bed_state() {
    use dutchman_print::{
        backend::Error,
        history::{self, Filter},
    };
    use std::time::Duration;
    // Each case owns its printer, server, and files, so the real waits can overlap.
    let case = |action: &'static str, failure: &'static str| async move {
        let mut f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("history")).unwrap();
        let backend = Safety::new(Arc::new(Printers::new(f.config()).unwrap()))
            .with_history(dir.path().join("history"));
        backend
            .prepare("one", &input(dir.path()), "test", Options::default())
            .await
            .unwrap();
        backend.clear("test").await.unwrap();
        backend.start("one").await.unwrap();
        if action == "resume" {
            backend.pause("test").await.unwrap();
        }
        let live = backend.printer("test").await.unwrap();
        let job = serde_json::to_value(backend.job("one").await.unwrap()).unwrap();
        backend.flush_history().await;
        let root = dir.path().join("history");
        let before =
            serde_json::to_value(history::query(&root, &Filter::default()).await.unwrap()).unwrap();
        let commands = f.commands().await;
        if failure == "connect" {
            f.task.abort();
            // Joining ensures the listening socket has been dropped.
            let _ = (&mut f.task).await;
        } else {
            let mut m = f.shared.machine.lock().await;
            m.auth = failure == "login";
            m.slow = failure == "deadline";
        }
        let error = tokio::time::timeout(
            Duration::from_secs(60),
            control_action(&backend, action, &live),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(error, Error::NotSent(_)),
            "{action}/{failure}: {error:?}"
        );
        if failure == "deadline" {
            assert!(
                matches!(error, Error::NotSent(ref message) if message == "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.")
            );
        }
        if failure == "connect" {
            let address = f
                .url
                .strip_prefix("http://")
                .unwrap()
                .strip_suffix("/proxy/")
                .unwrap();
            let listener = tokio::net::TcpListener::bind(address).await.unwrap();
            let app = Router::new().fallback(handle).with_state(f.shared.clone());
            f.task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
        }
        {
            let mut m = f.shared.machine.lock().await;
            m.auth = false;
            m.slow = false;
        }
        backend.flush_history().await;
        assert_eq!(
            serde_json::to_value(history::query(&root, &Filter::default()).await.unwrap()).unwrap(),
            before,
            "{action}/{failure}"
        );
        assert_eq!(
            serde_json::to_value(backend.job("one").await.unwrap()).unwrap(),
            job,
            "{action}/{failure}"
        );
        assert_eq!(
            backend.printer("test").await.unwrap().needs_clearing,
            live.needs_clearing,
            "{action}/{failure}"
        );
        assert_eq!(f.commands().await, commands, "{action}/{failure}");
    };
    // A refused connection frees its port and binds it again, so nothing else may bind then.
    let actions = ["stop", "cancel", "pause", "resume"];
    for action in actions {
        case(action, "connect").await;
    }
    futures_util::future::join_all(
        actions
            .into_iter()
            .flat_map(|action| ["login", "deadline"].map(|failure| case(action, failure))),
    )
    .await;
}

#[tokio::test]
async fn written_controls_with_lost_or_stalled_replies_are_uncertain_and_not_resent() {
    use dutchman_print::{
        backend::Error,
        history::{self, Filter},
    };
    use std::time::Duration;
    // Each case owns its printer, server, and files, so the real waits can overlap.
    let case = |action: &'static str, failure: &'static str| async move {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("history");
        std::fs::create_dir_all(&root).unwrap();
        let backend =
            Safety::new(Arc::new(Printers::new(f.config()).unwrap())).with_history(root.clone());
        backend
            .prepare("one", &input(dir.path()), "test", Options::default())
            .await
            .unwrap();
        backend.clear("test").await.unwrap();
        backend.start("one").await.unwrap();
        if action == "resume" {
            backend.pause("test").await.unwrap();
        }
        let live = backend.printer("test").await.unwrap();
        let before = f.commands().await.len();
        f.shared.machine.lock().await.control_reply = Some(failure);
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            control_action(&backend, action, &live),
        )
        .await
        .unwrap();
        // Stop and Cancel succeed when fresh status then confirms the printer stopped,
        // even though their own reply was lost; Pause and Resume stay uncertain.
        if matches!(action, "pause" | "resume") {
            assert!(result.is_err(), "{action}/{failure}: {result:?}");
        }
        assert!(
            !matches!(result, Err(Error::NotSent(_))),
            "{action}/{failure}"
        );
        f.shared.machine.lock().await.control_reply = None;
        // Reconcile repeatedly without another action; no automatic resend.
        for _ in 0..3 {
            let _ = backend.printer("test").await;
            let _ = backend.job("one").await;
        }
        assert_eq!(f.commands().await.len(), before + 1, "{action}/{failure}");
        if matches!(action, "pause" | "resume") {
            backend.cancel("one").await.unwrap();
        }
        backend.flush_history().await;
        let records = history::query(&root, &Filter::default()).await.unwrap();
        assert_eq!(
            records
                .iter()
                .filter(|r| r.job_id.as_deref() == Some("one") && r.outcome != "bed_clear")
                .count(),
            1,
            "{action}/{failure}"
        );
    };
    futures_util::future::join_all(
        ["stop", "cancel", "pause", "resume"]
            .into_iter()
            .flat_map(|action| ["lost", "stall", "partial"].map(|failure| case(action, failure))),
    )
    .await;
}

#[path = "helpers/shutdown_matrix.rs"]
mod shutdown_matrix;

#[tokio::test]
async fn confirmed_controls_drain_protocol_reply_at_shutdown() {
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
        f.shared.machine.lock().await.hold_reply = true;
        case.drain(&f.shared.entered, &f.shared.release, "test", action)
            .await;
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|c| c["command"] == "cancel")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn confirmed_controls_drain_before_dispatch_at_shutdown() {
    for boundary in [
        shutdown_matrix::Boundary::CommandLock,
        shutdown_matrix::Boundary::LiveStatus,
    ] {
        for action in ["stop", "cancel"] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let raw = Arc::new(Printers::new(f.config()).unwrap());
            let (case, pending) = shutdown_matrix::Case::pending_prepared(
                raw,
                dir.path(),
                "test",
                "one",
                &input(dir.path()),
                action,
                boundary,
            )
            .await;
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c["command"] == "cancel")
                    .count(),
                0
            );
            case.drain(&pending.entered, &pending.release, "test", action)
                .await;
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c["command"] == "cancel")
                    .count(),
                1
            );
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
async fn sliced_gcode_sends_the_bytes_that_were_checked() {
    let f = Fake::new().await;
    sliced::sends_the_checked_bytes(f.config(), "/api/files/local/dutchman-").await;
}

#[path = "helpers/twin.rs"]
mod twin;

#[tokio::test]
async fn an_identical_twin_starts_a_shared_file_only_on_dispatch() {
    async fn changes(f: &Fake) -> usize {
        let machine = f.shared.machine.lock().await;
        machine
            .records
            .iter()
            .filter(|r| r.0 != Method::GET)
            .count()
    }
    let (a, b) = (Fake::new().await, Fake::new().await);
    let offered = twin::offer(twin::pair(a.config(), b.config())).await;
    assert_eq!((changes(&a).await, changes(&b).await), (0, 0));
    offered.dispatch().await;
    assert_eq!(changes(&a).await, 0);
    assert!(changes(&b).await > 0);
}

#[tokio::test]
async fn a_file_transfer_is_not_offered_as_a_print_to_stop() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.name = Some("external.gcode".into());
        m.state = "Transferring file to SD".into();
    }
    let b = Printers::new(f.config()).unwrap();
    let error = b
        .stop(
            "test",
            "local/external.gcode",
            "external.gcode",
            Some("external.gcode"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::NotSent(ref m) if m.contains("copying a file") && m.contains("Nothing was sent")),
        "{error}"
    );
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn stop_reaches_a_live_job_while_unnamed() {
    for (state, reported, change) in [(
        "Printing",
        "printing",
        Some(("/job/file/display".into(), Some(json!("x".repeat(300))))),
    )] {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.name = Some("external.gcode".into());
            m.state = state.into();
            m.optional = change;
        }
        let (_dir, app) = controls::stop_app(f.config(), None);
        controls::confirmed_stop_while(&app, "test", reported).await;
        assert_eq!(f.commands().await, vec![json!({"command":"cancel"})]);
    }
}
