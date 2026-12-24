//! Handwritten protocol fixtures served only on a test-owned loopback socket.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "helpers/frozen_time.rs"]
mod frozen_time;

#[path = "helpers/concurrent.rs"]
mod concurrent;
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;

#[cfg(unix)]
#[path = "helpers/farm_load.rs"]
mod farm_load;
#[path = "helpers/moonraker.rs"]
mod farm_moonraker;
use farm_moonraker::stalled_reply;
#[path = "helpers/synthetic_server.rs"]
mod synthetic_server;

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use dutchman_print::{
    backend::{Backend, JobState, Options, PrinterState},
    config::Config,
    printers::Printers,
    prusalink::Client,
    safety::Safety,
};
use md5::{Digest as _, Md5};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, Notify};

#[derive(Clone)]
struct Recorded {
    #[cfg(unix)]
    received: std::time::Instant,
    peer: std::net::SocketAddr,
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Bytes,
}
struct Machine {
    pub optional: Option<(String, Option<Value>)>,
    state: String,
    progress: u64,
    id: u64,
    name: String,
    file: Vec<u8>,
    records: Vec<Recorded>,
    digest: bool,
    username: String,
    upload_code: u16,
    start_code: u16,
    lost: bool,
    stall_start: Option<bool>,
    bad_size: bool,
    bad_type: bool,
    wrong_id: bool,
    info: Value,
    version: Value,
    storage: Value,
    missing: bool,
    slow: bool,
    block_upload: bool,
    concurrent: bool,
    block_start: bool,
    hold_start: bool,
    hold_controls: bool,
    hold_status: bool,
    hold_reply: bool,
    transition: Option<(String, usize)>,
    delayed: bool,
    stale: Option<Method>,
}
struct Shared {
    machine: Mutex<Machine>,
    entered: Arc<Notify>,
    status_entered: Notify,
    status_release: Notify,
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
fn md5(text: &str) -> String {
    Md5::digest(text)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn digest_ok(header: Option<&str>, method: &Method, path: &str, username: &str) -> bool {
    let Some(header) = header.and_then(|v| v.strip_prefix("Digest ")) else {
        return false;
    };
    let fields: std::collections::HashMap<_, _> = header
        .split(", ")
        .filter_map(|v| v.split_once('='))
        .map(|(k, v)| (k, v.trim_matches('"')))
        .collect();
    let Some(cnonce) = fields.get("cnonce") else {
        return false;
    };
    let ha1 = md5(&format!("{username}:test realm:secret"));
    let ha2 = md5(&format!("{method}:{path}"));
    fields.get("username") == Some(&username)
        && fields.get("uri") == Some(&path)
        && fields.get("qop") == Some(&"auth")
        && fields
            .get("nc")
            .is_some_and(|nc| u32::from_str_radix(nc, 16).is_ok_and(|n| n > 0))
        && fields.get("response").copied()
            == Some(
                md5(&format!(
                    "{ha1}:test-nonce:{}:{cnonce}:auth:{ha2}",
                    fields["nc"]
                ))
                .as_str(),
            )
}
use synthetic_server::Broken;
async fn handle(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let bytes = axum::body::to_bytes(body, 200 << 20).await.unwrap();
    let mut m = shared.machine.lock().await;
    if m.hold_status && path == "/api/v1/status" {
        m.hold_status = false;
        drop(m);
        shared.status_entered.notify_one();
        shared.status_release.notified().await;
        m = shared.machine.lock().await;
    }

    m.records.push(Recorded {
        #[cfg(unix)]
        received: std::time::Instant::now(),
        peer,
        method: parts.method.clone(),
        path: path.clone(),
        headers: parts.headers.clone(),
        body: bytes.clone(),
    });

    if m.concurrent && parts.method != axum::http::Method::GET {
        drop(m);
        // Let the competing future run while this command is in flight.
        tokio::task::yield_now().await;
        m = shared.machine.lock().await;
    }
    let authenticated = if m.digest {
        digest_ok(
            parts
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            &parts.method,
            &path,
            &m.username,
        )
    } else {
        parts
            .headers
            .get("x-api-key")
            .is_some_and(|v| v == "secret")
    };
    if !authenticated {
        return (StatusCode::UNAUTHORIZED, [("www-authenticate", "Digest realm=\"test realm\", nonce=\"test-nonce\", qop=\"auth,auth-int\", algorithm=MD5")]).into_response();
    }
    if m.stale.as_ref() == Some(&parts.method) {
        m.stale = None;
        return (
            StatusCode::UNAUTHORIZED,
            [(
                "www-authenticate",
                "Digest realm=\"test realm\", nonce=\"test-nonce\", qop=\"auth\", stale=true",
            )],
        )
            .into_response();
    }
    if m.slow && path == "/api/v1/status" {
        drop(m);
        std::future::pending::<()>().await;
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    match (parts.method.as_str(), path.as_str()) {
        ("GET", "/api/v1/status") => {
            if m.state == "BUSY" { shared.polled.notify_one(); }
            if m.hold_start && m.state == "PAUSED" { shared.polled.notify_one(); }
            if let Some((state, remaining)) = m.transition.take() {
                if remaining == 0 { m.state = state; }
                else { m.transition = Some((state, remaining - 1)); }
            }
            if m.missing { return axum::Json(json!({})).into_response(); }
            let mut value = json!({"printer":{"state":m.state,"temp_nozzle":205.0,"temp_bed":60.0}});
            if matches!(m.state.as_str(), "PRINTING" | "PAUSED" | "FINISHED" | "STOPPED" | "ATTENTION" | "ERROR") && !m.name.is_empty() {
                value["job"] = json!({"id":m.id,"progress":m.progress,"time_remaining":120});
            }
            axum::Json(crate::controls::optional(value, &m.optional)).into_response()
        }
        ("GET", "/api/v1/job") => axum::Json(controls::optional(json!({"id":m.id + u64::from(m.wrong_id),"state":m.state,"file":{"name":m.name}}), &m.optional)).into_response(),
        ("GET", "/api/v1/info") => axum::Json(m.info.clone()).into_response(),
        ("GET", "/api/version") => axum::Json(m.version.clone()).into_response(),
        ("GET", "/api/v1/storage") => axum::Json(m.storage.clone()).into_response(),
        ("PUT", _) if path.starts_with("/api/v1/files/") => {
            if m.block_upload { drop(m); shared.entered.notify_one(); shared.release.notified().await; m = shared.machine.lock().await; }
            if m.upload_code != 201 { return StatusCode::from_u16(m.upload_code).unwrap().into_response(); }
            m.name = path.rsplit('/').next().unwrap().into(); m.file = bytes.to_vec();
            StatusCode::CREATED.into_response()
        }
        ("DELETE", _) if path.starts_with("/api/v1/files/") => { m.file.clear(); StatusCode::NO_CONTENT.into_response() }
        ("GET", _) if path.starts_with("/api/v1/files/") => axum::Json(json!({"name":m.name,"size":m.file.len() + usize::from(m.bad_size),"type": if m.bad_type { "FIRMWARE" } else { "PRINT_FILE" }})).into_response(),
        ("POST", _) if path.starts_with("/api/v1/files/") => {
            if m.block_start { drop(m); shared.entered.notify_one(); shared.release.notified().await; m = shared.machine.lock().await; }
            if m.start_code != 204 { return StatusCode::from_u16(m.start_code).unwrap().into_response(); }
            m.state = if m.hold_start { "PAUSED" } else { "PRINTING" }.into(); m.id += 1;
            if let Some(partial) = m.stall_start { return stalled_reply::response_signaled(partial, Some(shared.entered.clone())); }
if m.lost { return Response::builder().status(200).body(Body::new(Broken)).unwrap(); }
            if m.hold_reply {
                m.hold_reply = false;
                drop(m);
                shared.entered.notify_one();
                shared.release.notified().await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        ("PUT" | "DELETE", _) if path.starts_with("/api/v1/job/") => {
            if m.hold_controls && parts.method == Method::PUT { shared.polled.notify_one(); return StatusCode::NO_CONTENT.into_response(); }
            let live = format!("/api/v1/job/{}", m.id);
            if path == format!("{live}/pause") { m.state = "PAUSED".into(); }
            else if path == format!("{live}/resume") { m.state = "PRINTING".into(); }
            else if path == live && parts.method == Method::DELETE { m.state = "STOPPED".into(); }
            else { return StatusCode::NOT_FOUND.into_response(); }
            if m.delayed {
                let next = m.state.clone();
                m.state = if next == "PRINTING" { "PAUSED" } else { "PRINTING" }.into();
                m.transition = Some((next, 2));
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
                state: "IDLE".into(),
                progress: 42,
                id: 40,
                name: String::new(),
                file: Vec::new(),
                optional: None,
                records: Vec::new(),
                digest: false,
                username: "maker".into(),
                upload_code: 201,
                start_code: 204,
                lost: false,
                stall_start: None,
                bad_size: false,
                bad_type: false,
                wrong_id: false,
                missing: false,
                slow: false,
                block_upload: false,
                concurrent: false,
                block_start: false,
                hold_start: false,
                hold_controls: false,
                hold_status: false,
                hold_reply: false,
                delayed: false,
                stale: None,
                transition: None,
                info: json!({"serial":"synthetic-1","nozzle_diameter":0.4,"mmu":false}),
                version: json!({"firmware":"test-1"}),
                storage: json!({"storage_list":[{"path":"/test-disk","available":true,"read_only":false,"free_space":1000000}]}),
            }),
            entered: Arc::new(Notify::new()),
            status_entered: Notify::new(),
            status_release: Notify::new(),
            release: Notify::new(),
            polled: Notify::new(),
        });
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(handle).with_state(shared.clone());
        let app = ipv6::check_host(app, &listener);
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self { shared, url, task }
    }
    fn config(&self) -> Config {
        let mut config: Config = toml::from_str("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='prusalink'\nid='test'\nname='Test printer'\nmodel='Test model'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n").unwrap();
        let p = &mut config.printers[0];
        p.url = Some(self.url.clone());
        p.api_key = Some("secret".into());
        config.slicer.as_mut().unwrap().path =
            Some(env!("CARGO_BIN_EXE_dutchman-fake-slicer").into());
        config
    }
    async fn backend(&self, dir: &Path) -> Arc<Safety> {
        let input = slicer_input(dir);
        let backend = Arc::new(Safety::new(Arc::new(Printers::new(self.config()).unwrap())));
        backend
            .prepare("one", &input, "test", Options::default())
            .await
            .unwrap();
        backend
    }
    async fn count(&self, method: Method) -> usize {
        self.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| r.method == method && r.path.starts_with("/api/v1/files/"))
            .count()
    }
}

fn slicer_input(dir: &Path) -> PathBuf {
    slicer_fixture::input(dir, |input| {
        let folder = input.parent().unwrap();
        vec![
            "--export-gcode".to_string(),
            "--no-binary-gcode".into(),
            format!("--output={}", folder.join("sliced.gcode").display()),
            "--printer-profile=Machine".into(),
            "--print-profile=Draft".into(),
            "--material-profile=PLA".into(),
            input.to_str().unwrap().into(),
        ]
    })
}

#[tokio::test]
async fn preparation_uses_canonical_paths_and_single_value_arguments() {
    let fake = Fake::new().await;
    let dir = tempfile::Builder::new()
        .prefix("prusalink job= ")
        .tempdir()
        .unwrap();
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    // Force a different canonical spelling on Linux too, without symlink
    // privileges on Windows. Spaces and '=' must remain inside one argument.
    let alias = dir.path().join("nested").join("..");
    assert_ne!(alias.join("input.3mf"), dir.path().join("input.3mf"));
    let backend = fake.backend(&alias).await;
    let job = backend.job("one").await.unwrap();
    assert_eq!(job.estimate.seconds, Some(123));
    assert_eq!(job.estimate.layers, Some(12));
    assert!(dir.path().join("started").is_file());
    assert_eq!(fake.count(Method::PUT).await, 0);
    assert_eq!(fake.count(Method::POST).await, 0);
}

#[tokio::test]
async fn every_documented_state_and_optional_telemetry() {
    let fake = Fake::new().await;
    let client = Client::new(fake.config().printers.remove(0)).unwrap();
    for (state, expected) in [
        ("IDLE", PrinterState::Idle),
        ("READY", PrinterState::Idle),
        ("FINISHED", PrinterState::Idle),
        ("STOPPED", PrinterState::Idle),
        ("PRINTING", PrinterState::Printing),
        ("BUSY", PrinterState::Busy),
        ("PAUSED", PrinterState::Paused),
        ("ATTENTION", PrinterState::Attention),
        ("ERROR", PrinterState::Error),
        ("FUTURE", PrinterState::Error),
    ] {
        fake.shared.machine.lock().await.state = state.into();
        let snapshot = client.snapshot().await.unwrap();
        assert_eq!(snapshot.printer.state, expected);
        assert_eq!(snapshot.printer.detail.as_deref(), Some(state));
        assert_eq!(snapshot.printer.progress, None);
        assert_eq!(snapshot.printer.seconds_left, None);
    }
    {
        let mut m = fake.shared.machine.lock().await;
        m.state = "PRINTING".into();
        m.name = "test.gcode".into();
    }
    let p = client.snapshot().await.unwrap().printer;
    assert_eq!(p.progress, Some(0.42));
    assert_eq!(p.seconds_left, Some(120));
    assert_eq!(p.job_name.as_deref(), Some("test.gcode"));
    assert_eq!(p.nozzle_temperature, Some(205.0));
}

#[tokio::test]
async fn key_digest_wrong_credentials_and_offline_list() {
    let fake = Fake::new().await;
    assert_eq!(
        Printers::new(fake.config())
            .unwrap()
            .printers()
            .await
            .unwrap()[0]
            .state,
        PrinterState::Idle
    );
    let mut bad = fake.config();
    bad.printers[0].api_key = Some("wrong".into());
    let result = Printers::new(bad).unwrap().printers().await.unwrap();
    assert_eq!(result[0].state, PrinterState::Offline);
    assert!(result[0]
        .detail
        .as_ref()
        .unwrap()
        .contains("Authentication"));
    fake.shared.machine.lock().await.digest = true;
    let mut config = fake.config();
    config.printers[0].api_key = None;
    config.printers[0].username = Some("maker".into());
    config.printers[0].password = Some("secret".into());
    assert_eq!(
        Printers::new(config).unwrap().printers().await.unwrap()[0].state,
        PrinterState::Idle
    );
    let mut bad = fake.config();
    bad.printers[0].api_key = None;
    bad.printers[0].username = Some("maker".into());
    bad.printers[0].password = Some("wrong".into());
    assert_eq!(
        Printers::new(bad).unwrap().printers().await.unwrap()[0].state,
        PrinterState::Offline
    );
    let backend = Printers::new(fake.config()).unwrap();
    fake.task.abort();
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        PrinterState::Offline
    );
}

#[tokio::test]
async fn start_upload_headers_live_controls_and_bed_clearance() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    let refused = b.start("one").await.unwrap_err().to_string();
    assert!(
        refused.contains("Bed clearance needs acknowledgement"),
        "{refused}"
    );
    b.clear("test").await.unwrap();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    {
        let m = fake.shared.machine.lock().await;
        let upload = m
            .records
            .iter()
            .find(|r| r.method == Method::PUT && r.path.starts_with("/api/v1/files/"))
            .unwrap();
        assert!(upload.path.starts_with("/api/v1/files/test-disk/"));
        assert_eq!(upload.headers["Print-After-Upload"], "?0");
        assert_eq!(upload.headers["Overwrite"], "?0");
        assert_eq!(upload.headers["Content-Type"], "application/octet-stream");
        assert_eq!(
            upload.headers["Content-Length"]
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            upload.body.len()
        );
        assert_eq!(
            upload.body.as_ref(),
            std::fs::read(dir.path().join("sliced.gcode")).unwrap()
        );
        assert_eq!(m.records[0].path, "/api/v1/status");
    }
    assert!(b.clear("test").await.is_err());
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert!(b.pause("test").await.is_err());
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    b.clear("test").await.unwrap();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    let m = fake.shared.machine.lock().await;
    for action in ["/pause", "/resume", ""] {
        assert!(m
            .records
            .iter()
            .any(|r| r.path == format!("/api/v1/job/41{action}") && r.method != Method::GET));
    }
}

#[tokio::test]
async fn refuse_busy_attention_unknown_missing_and_stale_readiness() {
    for state in [
        "BUSY",
        "ATTENTION",
        "PRINTING",
        "PAUSED",
        "ERROR",
        "FUTURE",
        "FINISHED",
        "STOPPED",
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        fake.shared.machine.lock().await.state = state.into();
        assert!(b.start("one").await.is_err(), "{state}");
        assert_eq!(fake.count(Method::PUT).await, 0);
        assert!(b.resume("test").await.is_err());
    }
    for slow in [false, true] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = fake.shared.machine.lock().await;
            m.slow = slow;
            m.missing = !slow;
        }
        assert!(b.start("one").await.is_err());
        assert!(b.resume("test").await.is_err());
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn upload_conflicts_incomplete_validation_and_start_conflicts() {
    for mode in ["upload", "size", "type", "start"] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = fake.shared.machine.lock().await;
            match mode {
                "upload" => m.upload_code = 409,
                "size" => m.bad_size = true,
                "type" => m.bad_type = true,
                _ => m.start_code = 409,
            }
        }
        assert!(b.start("one").await.is_err());
        assert_eq!(fake.count(Method::PUT).await, 1);
        assert_eq!(fake.count(Method::POST).await, usize::from(mode == "start"));
        if mode == "start" {
            assert!(b.start("one").await.is_err());
            assert_eq!(fake.count(Method::POST).await, 1);
        }
    }
}

#[tokio::test]
async fn lost_start_reply_is_reconciled_and_never_retried() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    fake.shared.machine.lock().await.lost = true;
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("The reply to Start was lost."));
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(fake.count(Method::POST).await, 1);
    assert!(fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .rev()
        .any(|r| r.path == "/api/v1/status"));
}

#[tokio::test]
async fn replacement_job_and_old_terminal_outcome_never_control_a_new_job() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    b.pause("test").await.unwrap();
    {
        let mut m = fake.shared.machine.lock().await;
        m.id = 99;
        m.state = "FINISHED".into();
    }
    assert_eq!(b.job("one").await.unwrap().state, JobState::Ended);
    fake.shared.machine.lock().await.state = "PAUSED".into();
    assert!(b.resume("test").await.is_err());
    assert!(b.cancel("one").await.is_err());
    assert!(!fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|r| r.path.starts_with("/api/v1/job/99")));
}

#[tokio::test]
async fn changed_bytes_identity_firmware_and_tooling_require_review() {
    for mode in ["input", "output", "serial", "firmware", "nozzle"] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        match mode {
            "input" => std::fs::write(dir.path().join("input.3mf"), b"changed").unwrap(),
            "output" => std::fs::write(dir.path().join("sliced.gcode"), b"G1 X99").unwrap(),
            "serial" => fake.shared.machine.lock().await.info["serial"] = json!("changed"),
            "firmware" => fake.shared.machine.lock().await.version["firmware"] = json!("changed"),
            _ => fake.shared.machine.lock().await.info["nozzle_diameter"] = json!(0.6),
        }
        assert!(
            b.start("one")
                .await
                .unwrap_err()
                .to_string()
                .contains(if mode == "nozzle" {
                    "nozzle"
                } else {
                    "changed"
                }),
            "{mode}"
        );
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn stop_during_upload_or_start_cancels_the_same_live_job() {
    for upload in [false, true] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = fake.shared.machine.lock().await;
            m.block_upload = upload;
            m.block_start = !upload;
        }
        let start = {
            let b = b.clone();
            tokio::spawn(async move { b.start("one").await })
        };
        fake.shared.entered.notified().await;
        let stop = {
            let b = b.clone();
            tokio::spawn(async move { b.cancel("one").await })
        };
        tokio::task::yield_now().await;
        fake.shared.release.notify_one();
        assert_eq!(start.await.unwrap().unwrap().state, JobState::Cancelled);
        assert_eq!(stop.await.unwrap().unwrap().state, JobState::Cancelled);
        assert!(fake
            .shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .any(|r| r.method == Method::DELETE && r.path == "/api/v1/job/41"));
    }
}

#[tokio::test]
async fn profile_mismatches_and_unresolved_material_slots_are_refused() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let _ = fake.backend(dir.path()).await;
    let b = Printers::new(fake.config()).unwrap();
    for options in [
        Options {
            printer_profile: Some("Other model or plate".into()),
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
        assert!(b
            .prepare("other", &dir.path().join("input.3mf"), "test", options)
            .await
            .is_err());
    }
    fake.shared.machine.lock().await.info["mmu"] = json!(true);
    assert!(b
        .prepare(
            "other",
            &dir.path().join("input.3mf"),
            "test",
            Options::default()
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("slot"));
}

#[tokio::test]
async fn binary_gcode_and_unwritable_storage_never_start() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let _ = fake.backend(dir.path()).await;
    std::fs::write(dir.path().join("mode"), b"binary").unwrap();
    let b = Printers::new(fake.config()).unwrap();
    assert!(b
        .prepare(
            "binary",
            &dir.path().join("input.3mf"),
            "test",
            Options::default()
        )
        .await
        .is_err());
    for storage in [
        json!({"storage_list":[]}),
        json!({"storage_list":[{"path":"/test","available":true,"read_only":true,"free_space":1000000}]}),
        json!({"storage_list":[{"path":"/test","available":true,"read_only":false,"free_space":0}]}),
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        fake.shared.machine.lock().await.storage = storage;
        assert!(b.start("one").await.is_err());
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn terminal_outcomes_are_distinct_and_idle_does_not_mean_done() {
    for (state, expected) in [
        ("FINISHED", JobState::Done),
        ("STOPPED", JobState::Cancelled),
        ("ERROR", JobState::Failed),
        ("IDLE", JobState::Ended),
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        fake.shared.machine.lock().await.state = state.into();
        assert_eq!(b.job("one").await.unwrap().state, expected);
        assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
        if state == "ERROR" {
            assert!(!fake.shared.machine.lock().await.file.is_empty());
            fake.shared.machine.lock().await.state = "IDLE".into();
            assert_eq!(b.job("one").await.unwrap().state, expected);
        }
        assert!(!fake.shared.machine.lock().await.file.is_empty());
        assert_eq!(fake.count(Method::DELETE).await, 0);
        b.forget("one").await.unwrap();
        assert!(fake.shared.machine.lock().await.file.is_empty());
        assert_eq!(
            fake.shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/files/"))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn digest_machine_commands_are_sent_once_and_authentication_stays_private() {
    let fake = Fake::new().await;
    fake.shared.machine.lock().await.digest = true;
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    let mut config = fake.config();
    config.printers[0].api_key = None;
    config.printers[0].username = Some("maker".into());
    config.printers[0].password = Some("secret".into());
    let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
    b.prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    b.pause("test").await.unwrap();
    b.resume("test").await.unwrap();
    b.cancel("one").await.unwrap();
    assert_eq!(fake.count(Method::POST).await, 1);
    assert_eq!(fake.count(Method::PUT).await, 1);
    let public = serde_json::to_string(&b.printers().await.unwrap()).unwrap();
    assert!(!public.contains("secret"));
    assert!(!public.contains(&fake.url));
}

#[test]
fn config_refuses_credential_ambiguity_redirect_targets_and_non_http_urls() {
    let config: Config = toml::from_str(
        "[backend]\nkind='simulated'\n[[printers]]\nid='test'\nname='Test'\nmodel='Test'",
    )
    .unwrap();
    let base = config.printers[0].clone();
    for url in [
        "https://user:secret@127.0.0.1",
        "https://127.0.0.1/path",
        "http://user:secret@127.0.0.1",
        "http://127.0.0.1/path",
        "http://127.0.0.1/?secret",
        "file:///private",
    ] {
        let mut p = base.clone();
        p.url = Some(url.into());
        p.api_key = Some("secret".into());
        let error = Client::new(p).err().unwrap();
        assert!(!error.contains("secret"));
    }
    for (key, user, password) in [
        (None, None, None),
        (Some("secret"), Some("maker"), Some("secret")),
        (None, Some("maker"), None),
    ] {
        let mut p = base.clone();
        p.url = Some("http://127.0.0.1".into());
        p.api_key = key.map(str::to_owned);
        p.username = user.map(str::to_owned);
        p.password = password.map(str::to_owned);
        assert!(Client::new(p).is_err());
    }
}

#[tokio::test]
async fn restart_preserves_consumed_clearance_and_uncertain_start_marker() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let _ = fake.backend(dir.path()).await;
    let jobs_path = dir.path().join("jobs.json");
    let safety_path = dir.path().join("safety.json");
    let raw = Arc::new(
        Printers::new(fake.config())
            .unwrap()
            .with_store(jobs_path.clone()),
    );
    let b = Safety::new(raw).with_store(safety_path.clone());
    b.prepare(
        "one",
        &dir.path().join("input.3mf"),
        "test",
        Options::default(),
    )
    .await
    .unwrap();
    b.clear("test").await.unwrap();
    fake.shared.machine.lock().await.lost = true;
    assert!(b.start("one").await.is_err());
    // Recreate from the files written before sending Start, without a final save.
    let raw = Arc::new(Printers::new(fake.config()).unwrap());
    raw.restore(&jobs_path).await.unwrap();
    let b = Safety::new(raw);
    b.restore(&safety_path).await.unwrap();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(fake.count(Method::POST).await, 1);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    for path in [&jobs_path, &safety_path] {
        assert!(!std::fs::read_to_string(path).unwrap().contains("secret"));
    }
}

#[tokio::test]
async fn changed_configured_model_and_profiles_require_another_preparation() {
    for field in ["model", "printer", "print", "material"] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let _ = fake.backend(dir.path()).await;
        let b = Printers::new(fake.config()).unwrap();
        b.prepare(
            "one",
            &dir.path().join("input.3mf"),
            "test",
            Options::default(),
        )
        .await
        .unwrap();
        let state = dir.path().join("review.json");
        b.save(&state).await.unwrap();
        let mut config = fake.config();
        match field {
            "model" => config.printers[0].model = "Different model".into(),
            "printer" => {
                config.printers[0].printer_profile =
                    Some("Different model, volume, nozzle, or plate".into())
            }
            "print" => config.printers[0].print_profile = Some("Different tooling".into()),
            _ => config.printers[0].filament_profile = Some("Different material".into()),
        }
        let b = Printers::new(config).unwrap();
        b.restore(&state).await.unwrap();
        assert!(b
            .start("one")
            .await
            .unwrap_err()
            .to_string()
            .contains("profiles changed"));
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn contradictory_live_job_telemetry_blocks_controls() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    b.pause("test").await.unwrap();
    fake.shared.machine.lock().await.wrong_id = true;
    assert!(b.resume("test").await.is_err());
    assert!(b.cancel("one").await.is_err());
    assert_eq!(b.printers().await.unwrap()[0].state, PrinterState::Offline);
    assert!(!fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|r| r.path.ends_with("/resume") || r.method == Method::DELETE));
}

#[tokio::test]
async fn a_pending_stop_survives_failed_reconciliation_until_status_returns() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    fake.shared.machine.lock().await.wrong_id = true;
    assert!(b.cancel("one").await.is_err());
    assert!(!fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|r| r.method == Method::DELETE));
    fake.shared.machine.lock().await.wrong_id = false;
    // A Cancel that was never sent leaves no mark behind: a status read neither sends it
    // on its own nor hides that the job is still printing.
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(!fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|r| r.method == Method::DELETE));
    // Only a new, explicit Cancel stops it.
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(fake.count(Method::POST).await, 1);
    assert!(fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .any(|r| r.method == Method::DELETE && r.path == "/api/v1/job/41"));
}

#[tokio::test]
async fn a_new_external_terminal_report_requires_clearance_once() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    {
        let mut m = fake.shared.machine.lock().await;
        m.state = "FINISHED".into();
        m.name = "external.gcode".into();
        m.id = 80;
    }
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    b.clear("test").await.unwrap();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    fake.shared.machine.lock().await.id = 81;
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
}

#[allow(dead_code, clippy::panic)]
#[path = "helpers/bambu.rs"]
mod bambu_fake;

#[tokio::test]
async fn mixed_fleet_prepares_with_each_printers_slicer() {
    let prusa = Fake::new().await;
    let bambu = bambu_fake::Fake::new().await;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mini_dir = root.join("mini");
    let a1_dir = root.join("a1");
    std::fs::create_dir(&mini_dir).unwrap();
    std::fs::create_dir(&a1_dir).unwrap();
    let mini_input = slicer_input(&mini_dir);
    let mut config = prusa.config();
    config
        .slicers
        .insert("prusa".into(), config.slicer.take().unwrap());
    let mut a1 = config.printers[0].clone();
    a1.id = "a1".into();
    a1.kind = Some("bambu".into());
    a1.url = None;
    a1.api_key = None;
    a1.host = Some("127.0.0.1".into());
    a1.port = Some(bambu.port);
    a1.serial = Some("TESTSERIAL".into());
    a1.access_code = Some("test-access".into());
    a1.cert_sha256 = Some(dutchman_print::safety::hash(bambu.cert.as_ref()));
    config.printers.push(a1);
    let mut orca = config.slicers["prusa"].clone();
    orca.kind = "orcaslicer".into();
    orca.datadir = Some(a1_dir.join("presets"));
    config.slicers.insert("orca".into(), orca);
    for (category, name) in [
        ("machine", "Machine"),
        ("process", "Draft"),
        ("filament", "PLA"),
    ] {
        let dir = a1_dir.join("presets/user/default").join(category);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("preset.json"),
            serde_json::json!({"name": name}).to_string(),
        )
        .unwrap();
    }
    let a1_input = slicer_fixture::input(&a1_dir, |input| {
        vec![
            format!("--datadir={}", a1_dir.join("presets").display()),
            format!(
                "--load-filaments={}",
                a1_dir
                    .join("presets/user/default/filament/preset.json")
                    .display()
            ),
            format!(
                "--load-settings={};{}",
                a1_dir
                    .join("presets/user/default/machine/preset.json")
                    .display(),
                a1_dir
                    .join("presets/user/default/process/preset.json")
                    .display()
            ),
            "--slice=0".into(),
            "--export-3mf=sliced.3mf".into(),
            format!("--outputdir={}", a1_dir.display()),
            input.display().to_string(),
        ]
    });
    let orca = config.slicers.remove("orca").unwrap();
    assert!(Printers::new({
        // Rebuild below from the same mixed settings after each resolution refusal.
        let mut bad: Config = toml::from_str("[backend]\nkind='printers'\n").unwrap();
        bad.printers = config.printers.clone();
        bad.slicers = config.slicers.clone();
        bad
    })
    .err()
    .unwrap()
    .contains("needs a slicer of kind orcaslicer"));
    config.slicers.insert("orca".into(), orca.clone());
    config.slicers.insert("other-orca".into(), orca);
    let mut bad: Config = toml::from_str("[backend]\nkind='printers'\n").unwrap();
    bad.printers = config.printers.clone();
    bad.slicers = config.slicers.clone();
    assert!(Printers::new(bad).err().unwrap().contains("ambiguous"));
    config.printers[1].slicer = Some("orca".into());
    let backend = Printers::new(config).unwrap();
    assert_eq!(
        backend
            .prepare("mini", &mini_input, "test", Options::default())
            .await
            .unwrap()
            .seconds,
        Some(123)
    );
    assert_eq!(
        backend
            .prepare("a1", &a1_input, "a1", Options::default())
            .await
            .unwrap()
            .seconds,
        Some(123)
    );
    assert!(mini_dir.join("sliced.gcode").is_file());
    assert!(a1_dir.join("sliced.3mf").is_file());
}

#[derive(Default)]
struct ClearanceClock(std::sync::atomic::AtomicU64);
impl dutchman_print::simulated::Clock for ClearanceClock {
    fn now(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}
#[tokio::test]
async fn clearance_expires_and_failed_late_or_changed_reads_withdraw_it() {
    for mode in ["failure", "gap", "expiry", "identity", "activity"] {
        let fake = Fake::new().await;
        let clock = Arc::new(ClearanceClock::default());
        let b = Safety::new(Arc::new(Printers::new(fake.config()).unwrap())).timing(
            clock.clone(),
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(60),
        );
        b.clear("test").await.unwrap();
        match mode {
            "failure" => {
                fake.shared.machine.lock().await.missing = true;
                assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
                fake.shared.machine.lock().await.missing = false;
            }
            "gap" => clock.0.store(11, std::sync::atomic::Ordering::SeqCst),
            "expiry" => {
                for second in (5..=60).step_by(5) {
                    clock.0.store(second, std::sync::atomic::Ordering::SeqCst);
                    let p = b.printers().await.unwrap();
                    assert_eq!(p[0].needs_clearing, Some(second == 60));
                }
            }
            "identity" => {
                let mut m = fake.shared.machine.lock().await;
                m.state = "FINISHED".into();
                m.name = "external.gcode".into();
                m.id = 99;
            }
            _ => {
                fake.shared.machine.lock().await.state = "BUSY".into();
                b.printers().await.unwrap();
                fake.shared.machine.lock().await.state = "IDLE".into();
            }
        }
        assert_eq!(
            b.printers().await.unwrap()[0].needs_clearing,
            Some(true),
            "{mode}"
        );
    }
}
#[tokio::test]
async fn monitor_sees_activity_between_client_reads_and_stops_without_clearance() {
    let _clock = frozen_time::FrozenTime::new();
    let fake = Fake::new().await;
    let b = Arc::new(
        Safety::new(Arc::new(Printers::new(fake.config()).unwrap())).timing(
            Arc::new(dutchman_print::simulated::SystemClock::default()),
            std::time::Duration::from_secs(2),
            std::time::Duration::from_secs(60),
        ),
    );
    b.monitor();
    b.clear("test").await.unwrap();
    fake.shared.machine.lock().await.state = "BUSY".into();
    // Let the monitor register its timer before advancing the full cadence. Tokio rounds
    // timers up to the next millisecond, so exactly two seconds would not reach it.
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(2002)).await;
    fake.shared.polled.notified().await;
    // The monitor holds a strong reference until fresh() has observed BUSY.
    let began = std::time::Instant::now();
    while Arc::strong_count(&b) != 1 {
        assert!(began.elapsed() < std::time::Duration::from_secs(30));
        tokio::task::yield_now().await;
    }
    fake.shared.machine.lock().await.state = "IDLE".into();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    let reads = fake.shared.machine.lock().await.records.len();
    tokio::time::advance(std::time::Duration::from_millis(2200)).await;
    tokio::task::yield_now().await;
    assert_eq!(fake.shared.machine.lock().await.records.len(), reads);
}
#[tokio::test]
async fn ready_substitutes_for_remote_clearance_but_idle_does_not() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    assert!(b.start("one").await.is_err());
    fake.shared.machine.lock().await.state = "READY".into();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
}
#[tokio::test]
async fn installed_nozzle_must_match_sliced_profile_before_upload() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    fake.shared.machine.lock().await.info["nozzle_diameter"] = json!(0.6);
    let b = Printers::new(fake.config()).unwrap();
    let error = b
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("0.6 mm"));
    assert!(error.contains("0.4 mm"));
    assert_eq!(fake.count(Method::PUT).await, 0);
}
#[tokio::test]
async fn server_restart_reconciles_tracked_prusalink_job_before_cancel() {
    use tower::ServiceExt as _;
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    let raw = Arc::new(
        Printers::new(fake.config())
            .unwrap()
            .with_store(dir.path().join("jobs.json")),
    );
    let safety = Safety::new(raw);
    safety
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    safety.clear("test").await.unwrap();
    safety.start("one").await.unwrap();
    safety.save(&dir.path().join("safety.json")).await.unwrap();
    // Only the pre-Start record is needed: startup recovers the live id and state.
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    let app = dutchman_print::router(
        Arc::new(
            Printers::new(fake.config())
                .unwrap()
                .with_store(dir.path().join("jobs.json")),
        ),
        settings,
    );
    let request = axum::http::Request::post("/api/v1/confirmations")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"action":"cancel","printer":"test","job":"one"}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let challenge: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(challenge["observed"]["job_id"], "41");
    let request = axum::http::Request::post("/api/v1/jobs/one/cancel")
        .header("Plugin-Confirmation", "a".repeat(64))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"confirmation":challenge["id"]}).to_string(),
        ))
        .unwrap();
    assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::OK);
    assert_eq!(fake.shared.machine.lock().await.state, "STOPPED");
}

#[tokio::test]
async fn vanished_execution_ends_and_terminal_outcomes_stay_terminal() {
    for terminal in [None, Some("FINISHED"), Some("STOPPED")] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        if let Some(state) = terminal {
            fake.shared.machine.lock().await.state = state.into();
            b.printers().await.unwrap();
        }
        fake.shared.machine.lock().await.state = "IDLE".into();
        let expected = match terminal {
            Some("FINISHED") => JobState::Done,
            Some("STOPPED") => JobState::Cancelled,
            _ => JobState::Ended,
        };
        assert_eq!(b.job("one").await.unwrap().state, expected);
        fake.shared.machine.lock().await.state = "BUSY".into();
        assert_eq!(b.job("one").await.unwrap().state, expected);
    }
}

#[tokio::test]
async fn attention_and_busy_refuse_movement_and_attention_allows_cancel() {
    for (state, expected) in [
        ("ATTENTION", PrinterState::Attention),
        ("BUSY", PrinterState::Busy),
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        b.pause("test").await.unwrap();
        fake.shared.machine.lock().await.state = state.into();
        assert_eq!(b.printer("test").await.unwrap().state, expected);
        assert!(b.pause("test").await.is_err());
        assert!(b.resume("test").await.is_err());
        assert!(b.clear("test").await.is_err());
        assert!(b.start("one").await.is_err());
        assert_eq!(b.job("one").await.unwrap().state, JobState::Paused);
        if state == "ATTENTION" {
            assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
        }
    }
}

#[tokio::test]
async fn delayed_commands_poll_without_resending() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    fake.shared.machine.lock().await.delayed = true;
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    let m = fake.shared.machine.lock().await;
    for suffix in ["/pause", "/resume", "/41"] {
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method != Method::GET && r.path.ends_with(suffix))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn digest_reuses_connection_and_challenge_and_increments_nonce_count() {
    let fake = Fake::new().await;
    fake.shared.machine.lock().await.digest = true;
    let mut config = fake.config().printers.remove(0);
    config.api_key = None;
    config.username = Some("maker".into());
    config.password = Some("secret".into());
    let client = Client::new(config).unwrap();
    for _ in 0..4 {
        client.snapshot().await.unwrap();
    }
    let m = fake.shared.machine.lock().await;
    assert_eq!(
        m.records
            .iter()
            .map(|r| r.peer)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        1
    );
    assert_eq!(
        m.records
            .iter()
            .filter(|r| !r.headers.contains_key("authorization"))
            .count(),
        1
    );
    let counts: Vec<_> = m
        .records
        .iter()
        .filter_map(|r| r.headers.get("authorization"))
        .map(|v| {
            v.to_str()
                .unwrap()
                .split(", ")
                .find(|s| s.starts_with("nc="))
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        counts,
        ["nc=00000001", "nc=00000002", "nc=00000003", "nc=00000004"]
    );
}

#[tokio::test]
async fn failed_upload_and_validation_delete_without_start() {
    for mode in ["rejected", "size", "type"] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = fake.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = fake.shared.machine.lock().await;
            match mode {
                "rejected" => m.upload_code = 500,
                "size" => m.bad_size = true,
                _ => m.bad_type = true,
            }
        }
        assert!(b.start("one").await.is_err());
        assert_eq!(fake.count(Method::DELETE).await, 1);
        assert_eq!(fake.count(Method::POST).await, 0);
    }
}

#[tokio::test]
async fn stale_digest_resends_once_with_the_fresh_nonce() {
    let fake = Fake::new().await;
    fake.shared.machine.lock().await.digest = true;
    let mut config = fake.config().printers.remove(0);
    config.api_key = None;
    config.username = Some("maker".into());
    config.password = Some("secret".into());
    let client = Client::new(config).unwrap();
    client.snapshot().await.unwrap();
    fake.shared.machine.lock().await.stale = Some(Method::GET);
    client.snapshot().await.unwrap();
    // The printer refused the first PUT before acting on it; the one resend carries the new nonce.
    fake.shared.machine.lock().await.stale = Some(Method::PUT);
    let (code, _) = client
        .request(Method::PUT, "/api/v1/job/40/pause", Bytes::new(), false)
        .await
        .unwrap();
    assert!(code.is_success(), "{code}");
    let m = fake.shared.machine.lock().await;
    assert_eq!(
        m.records.iter().filter(|r| r.method == Method::PUT).count(),
        2
    );
    assert_eq!(
        m.records.iter().filter(|r| r.method == Method::GET).count(),
        4
    );
}

#[tokio::test]
async fn stalled_upload_is_deleted_and_never_started() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    fake.shared.machine.lock().await.block_upload = true;
    // The body fits the socket buffers, so the stall is the printer never replying.
    let request = tokio::time::timeout(std::time::Duration::from_secs(75), b.start("one"));
    tokio::pin!(request);
    tokio::select! {
        _ = fake.shared.entered.notified() => {}
        _ = &mut request => panic!("Upload completed before the peer stalled"),
    }
    let result = {
        // The peer consumed the body. Advance only the silent reply deadline,
        // keeping real I/O runnable for the required cleanup DELETE.
        let _clock = frozen_time::FrozenTime::new();
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        request.await.unwrap()
    };
    assert!(result.is_err());
    assert_eq!(fake.count(Method::DELETE).await, 1);
    assert_eq!(fake.count(Method::POST).await, 0);
    fake.shared.release.notify_one();
}

#[tokio::test]
async fn status_remains_bounded_while_an_upload_holds_the_job_lock() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    let backend = Arc::new(Printers::new(fake.config()).unwrap());
    backend
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    fake.shared.machine.lock().await.block_upload = true;
    let start = {
        let backend = backend.clone();
        tokio::spawn(async move { backend.start("one").await })
    };
    fake.shared.entered.notified().await;
    let reads = async { tokio::join!(backend.printer("test"), backend.printers()) };
    let (single, fleet) = tokio::time::timeout(std::time::Duration::from_secs(30), reads)
        .await
        .unwrap();
    // Upload has not started the job; live status remains reachable and idle.
    assert!(!start.is_finished());
    assert_eq!(single.unwrap().state, PrinterState::Idle);
    assert_eq!(fleet.unwrap()[0].state, PrinterState::Idle);
    fake.shared.release.notify_one();
    assert_eq!(start.await.unwrap().unwrap().state, JobState::Printing);
}

#[tokio::test]
async fn independent_printers_and_stop_during_start_poll() {
    use std::time::Duration;
    use tokio::time::timeout;
    for pending in [false, true] {
        let a = Fake::new().await;
        let b = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = slicer_input(dir.path());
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
async fn printer_stop_confirms_external_execution_and_rejects_replacement() {
    use tower::ServiceExt as _;
    for state in ["PRINTING", "PAUSED", "ATTENTION"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            m.state = state.into();
            m.id = 41;
            m.name = "External cube.gcode".into();
        }
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = dir.path().into();
        let app = dutchman_print::router(Arc::new(Printers::new(f.config()).unwrap()), settings);
        let request = axum::http::Request::post("/api/v1/printers/test/stop")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let issue = || {
            axum::http::Request::post("/api/v1/confirmations")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"action":"stop","printer":"test"}).to_string(),
                ))
                .unwrap()
        };
        let response = app.clone().oneshot(issue()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let challenge: Value = serde_json::from_slice(&body).unwrap();
        let summary = challenge["summary"].as_str().unwrap();
        assert!(!summary.contains("clearance required"));
        assert!(
            summary.contains("External cube.gcode")
                && !summary.contains("job ")
                && !summary.contains('%'),
            "{summary}"
        );
        // The question is short; what it stands for is still compared.
        assert_eq!(challenge["observed"]["job_id"], "41");
        f.shared.machine.lock().await.id += 1;
        let stop = |challenge: &Value, token: &str| {
            axum::http::Request::post("/api/v1/printers/test/stop")
                .header("Plugin-Confirmation", token.repeat(64))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"confirmation":challenge["id"]}).to_string(),
                ))
                .unwrap()
        };
        assert_eq!(
            app.clone()
                .oneshot(stop(&challenge, "a"))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(f.count(Method::DELETE).await, 0);
        let response = app.clone().oneshot(issue()).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let challenge: Value = serde_json::from_slice(&body).unwrap();
        f.shared.machine.lock().await.progress = 43;
        let response = app.clone().oneshot(stop(&challenge, "b")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let printer: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(printer["needs_clearing"], true);
        let m = f.shared.machine.lock().await;
        assert_eq!(m.state, "STOPPED");
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path == "/api/v1/job/42")
                .count(),
            1
        );
        assert!(!m
            .records
            .iter()
            .any(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/files/")));
    }
}

#[tokio::test]
async fn cli_stop_requires_confirmation_and_can_stop_an_external_job() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='prusalink'\nid='test'\nname='Test printer'\nmodel='Synthetic'\nurl={:?}\napi_key='secret'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", f.url)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "PRINTING".into();
        m.name = "External cube.gcode".into();
    }
    for yes in [false, true] {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["stop", "test"]);
        if yes {
            command.arg("--yes");
        }
        let result = command.output().await.unwrap();
        assert_eq!(
            result.status.success(),
            yes,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(if yes {
                "External cube.gcode"
            } else {
                "needs confirmation"
            }),
            "{stderr}"
        );
        let machine = f.shared.machine.lock().await;
        let stops = machine
            .records
            .iter()
            .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
            .count();
        assert_eq!(stops, usize::from(yes));
        assert_eq!(machine.state, if yes { "STOPPED" } else { "PRINTING" });
    }
}

#[tokio::test]
async fn api_reports_configured_controls() {
    let f = Fake::new().await;
    let (_dir, app) = controls::app(f.config());
    controls::listed(&app, controls::ALL).await;
}

// Pi responses use the same public v1 endpoints, with local storage and a user login.
async fn pi() -> (Fake, Config) {
    let fake = Fake::new().await;
    {
        let mut m = fake.shared.machine.lock().await;
        m.digest = true;
        m.username = "workshop".into();
        m.info = json!({"serial":"synthetic-mk3s", "mmu":false});
        m.version = json!({"api":"1.0.0", "version":"0.7.0", "printer":"1.3.1",
            "text":"Synthetic Pi", "firmware":"3.10.1", "capabilities":{"upload-by-put":true}});
        m.storage = json!({"storage_list":[{"path":"/local", "type":"LOCAL",
            "available":true, "read_only":false, "free_space":1000000}]});
    }
    let mut config = fake.config();
    let p = &mut config.printers[0];
    p.api_key = None;
    p.username = Some("workshop".into());
    p.password = Some("secret".into());
    (fake, config)
}

#[tokio::test]
async fn pi_digest_local_storage_text_and_controls() {
    let (fake, mut config) = pi().await;
    config.printers[0].nozzle_diameter = Some(0.4);
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
    b.prepare("pi", &input, "test", Options::default())
        .await
        .unwrap();
    assert!(b.start("pi").await.is_err()); // A clear bed still needs acknowledgement.
    b.clear("test").await.unwrap();
    assert_eq!(b.start("pi").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("pi").await.unwrap().state, JobState::Cancelled);
    let m = fake.shared.machine.lock().await;
    let upload = m
        .records
        .iter()
        .find(|r| r.method == Method::PUT && r.path.starts_with("/api/v1/files/"))
        .unwrap();
    assert!(upload.path.starts_with("/api/v1/files/local/"));
    assert!(upload.path.ends_with(".gcode"));
    assert!(upload.body.is_ascii() && !upload.body.starts_with(b"GCDE"));
    assert_eq!(upload.headers["print-after-upload"], "?0");
    assert!(m
        .records
        .iter()
        .any(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/files/local/")));
    assert!(!m
        .records
        .iter()
        .any(|r| r.headers.contains_key("x-api-key")));
    let first_read = m
        .records
        .iter()
        .position(|r| r.path == "/api/v1/status")
        .unwrap();
    let first_upload = m
        .records
        .iter()
        .position(|r| r.method == Method::PUT)
        .unwrap();
    assert!(first_read < first_upload);
}

#[tokio::test]
async fn pi_missing_nozzle_needs_config_and_reported_nozzle_takes_precedence() {
    for (configured, reported, accepted) in [
        (None, None, false),
        (Some(0.4), None, true),
        (Some(0.4), Some(0.6), false),
        (Some(0.6), Some(0.4), true),
        (Some(0.4), Some(0.0), false),
    ] {
        let (fake, mut config) = pi().await;
        config.printers[0].nozzle_diameter = configured;
        if let Some(d) = reported {
            fake.shared.machine.lock().await.info["nozzle_diameter"] = json!(d);
        }
        let dir = tempfile::tempdir().unwrap();
        let input = slicer_input(dir.path());
        let b = Printers::new(config).unwrap();
        let result = b.prepare("pi", &input, "test", Options::default()).await;
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        if configured.is_none() {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("Set nozzle_diameter"));
        }
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn storage_selection_refuses_ambiguity_and_checks_override() {
    for (selected, accepted) in [
        (None, false),
        (Some("local"), true),
        (Some("missing"), false),
        (Some("sdcard"), false),
    ] {
        let (fake, mut config) = pi().await;
        config.printers[0].nozzle_diameter = Some(0.4);
        config.printers[0].storage = selected.map(str::to_owned);
        fake.shared.machine.lock().await.storage["storage_list"]
            .as_array_mut()
            .unwrap()
            .extend([
                json!({"path":"/usb", "available":true,"read_only":false,"free_space":1000000}),
                json!({"path":"/sdcard", "available":true,"read_only":true,"free_space":1000000}),
            ]);
        let dir = tempfile::tempdir().unwrap();
        let input = slicer_input(dir.path());
        let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
        b.prepare("pi", &input, "test", Options::default())
            .await
            .unwrap();
        b.clear("test").await.unwrap();
        let result = b.start("pi").await;
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        assert_eq!(fake.count(Method::PUT).await, usize::from(accepted));
    }
}

#[tokio::test]
async fn pi_review_still_requires_identity_mmu_and_supported_uploads() {
    for field in ["serial", "firmware", "mmu", "upload-by-put"] {
        let (fake, mut config) = pi().await;
        config.printers[0].nozzle_diameter = Some(0.4);
        {
            let mut m = fake.shared.machine.lock().await;
            match field {
                "serial" => {
                    m.info.as_object_mut().unwrap().remove("serial");
                }
                "firmware" => {
                    m.version.as_object_mut().unwrap().remove("firmware");
                }
                "mmu" => {
                    m.info.as_object_mut().unwrap().remove("mmu");
                }
                _ => {
                    m.version["capabilities"]["upload-by-put"] = json!(false);
                }
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let input = slicer_input(dir.path());
        let b = Printers::new(config).unwrap();
        assert!(
            b.prepare("pi", &input, "test", Options::default())
                .await
                .is_err(),
            "{field}"
        );
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn pi_changed_identity_or_nozzle_blocks_start() {
    for field in ["printer", "serial", "mmu", "nozzle_diameter"] {
        let (fake, mut config) = pi().await;
        config.printers[0].nozzle_diameter = Some(0.4);
        let dir = tempfile::tempdir().unwrap();
        let input = slicer_input(dir.path());
        let b = Safety::new(Arc::new(Printers::new(config).unwrap()));
        b.prepare("pi", &input, "test", Options::default())
            .await
            .unwrap();
        b.clear("test").await.unwrap();
        {
            let mut m = fake.shared.machine.lock().await;
            match field {
                "printer" => {
                    m.version["printer"] = json!("different-type");
                }
                "serial" => {
                    m.info["serial"] = json!("different-printer");
                }
                "mmu" => {
                    m.info["mmu"] = json!(true);
                }
                _ => {
                    m.info["nozzle_diameter"] = json!(0.6);
                }
            }
        }
        assert!(b.start("pi").await.is_err(), "{field}");
        assert_eq!(fake.count(Method::PUT).await, 0);
        assert_eq!(fake.count(Method::POST).await, 0);
    }
}

#[tokio::test]
async fn pi_binary_output_is_refused() {
    let (fake, mut config) = pi().await;
    config.printers[0].nozzle_diameter = Some(0.4);
    let dir = tempfile::tempdir().unwrap();
    let input = slicer_input(dir.path());
    std::fs::write(dir.path().join("mode"), b"binary").unwrap();
    let b = Printers::new(config).unwrap();
    assert!(b
        .prepare("pi", &input, "test", Options::default())
        .await
        .is_err());
    assert_eq!(fake.count(Method::PUT).await, 0);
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
        .all(|r| r.method == Method::GET));
    backend.shutdown().await.unwrap();
}

#[tokio::test]
async fn storage_edge_cases_are_specific_and_make_no_requests() {
    use dutchman_print::backend::Error;
    let fake = Fake::new().await;
    let client = Client::new(fake.config().printers.remove(0)).unwrap();
    for (report, message) in [
        (json!({}), "Printer storage is unavailable. Read storage again."),
        (json!({"storage_list":[]}), "No available writable storage matches the configuration. Check printer storage and the storage setting."),
        (json!({"storage_list":[{"available":true,"read_only":false,"path":"/bad/path","free_space":10}]}), "Printer storage path is not supported. Check printer storage."),
        (json!({"storage_list":[{"available":true,"read_only":false,"path":"/usb"}]}), "Storage has insufficient or unknown free space. Check printer storage."),
        (json!({"storage_list":[{"available":true,"read_only":false,"path":"/usb","free_space":9}]}), "Storage has insufficient or unknown free space. Check printer storage."),
    ] {
        assert!(matches!(client.storage(&report,10), Err(Error::Refused(actual)) if actual == message));
    }
    let report = json!({"storage_list":[{"available":true,"read_only":false,"path":"/usb/","free_space":10}]});
    assert_eq!(client.storage(&report, 10).unwrap(), "usb");
    for (error, message) in [
        (
            Error::Authentication,
            "Authentication failed. Check printer credentials.",
        ),
        (
            Error::Refused("synthetic".into()),
            "Telemetry could not be reconciled. Read fresh status.",
        ),
        (Error::Unavailable, "Fresh telemetry unavailable."),
    ] {
        assert_eq!(client.offline(&error).detail.as_deref(), Some(message));
    }
    assert!(fake.shared.machine.lock().await.records.is_empty());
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
        let before = f
            .shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| {
                (r.method != Method::GET && r.path.starts_with("/api/v1/job/"))
                    || (r.method == Method::POST && r.path.starts_with("/api/v1/files/"))
            })
            .count();
        f.shared.machine.lock().await.concurrent = true;
        concurrent::two_starts(b.as_ref()).await;
        assert_eq!(
            f.shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(
                    |r| (r.method != Method::GET && r.path.starts_with("/api/v1/job/"))
                        || (r.method == Method::POST && r.path.starts_with("/api/v1/files/"))
                )
                .count(),
            before + 1
        );
    }
}

#[tokio::test]
async fn simultaneous_queue_dispatch_sends_exactly_one_command() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let path = slicer_input(dir.path());
    f.shared.machine.lock().await.concurrent = true;
    concurrent::queue_pair(
        Arc::new(concurrent::QueuePreparation(Arc::new(
            Printers::new(f.config()).unwrap(),
        ))),
        &std::fs::read(path).unwrap(),
    )
    .await;
    assert_eq!(
        f.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(
                |r| (r.method != Method::GET && r.path.starts_with("/api/v1/job/"))
                    || (r.method == Method::POST && r.path.starts_with("/api/v1/files/"))
            )
            .count(),
        1
    );
}

#[tokio::test]
async fn stalled_start_reply_is_refused_exactly_and_never_repeated() {
    let _clock = frozen_time::FrozenTime::new();
    for partial in [false, true] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = f.backend(dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.stall_start = Some(partial);
        let request = b.start("one");
        tokio::pin!(request);
        tokio::select! {
            _ = f.shared.entered.notified() => {}
            _ = &mut request => panic!("Start completed before the peer stalled"),
        }
        // The server accepted Start; expire its unchanged reply budget.
        let result = tokio::select! {
            result = &mut request => result,
            _ = async {
                loop {
                    tokio::time::advance(std::time::Duration::from_secs(61)).await;
                    tokio::task::yield_now().await;
                }
            } => panic!("Clock driver unexpectedly completed"),
        };
        assert_eq!(result.unwrap_err().to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
        assert!(b.start("one").await.is_err());
        assert_eq!(f.count(Method::POST).await, 1);
    }
}

/// The printer's status once it reports a live job; the first reads may predate the command.
async fn live_job(safety: &Safety, printer: &str) -> dutchman_print::backend::Printer {
    let began = std::time::Instant::now();
    loop {
        let live = safety.printer(printer).await.unwrap();
        if live.job_id.is_some() && live.job_name.is_some() {
            return live;
        }
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "No live job: {live:?}"
        );
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn stop_precedes_held_prusalink_start_pause_and_resume_replies() {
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
        let live = live_job(b.as_ref(), "test").await;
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
            f.shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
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
        let m = f.shared.machine.lock().await;
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method == Method::POST && r.path.starts_with("/api/v1/files/"))
                .count(),
            1
        );
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
                .count(),
            1
        );
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method == Method::PUT && r.path.ends_with("/pause"))
                .count(),
            usize::from(operation != "start")
        );
        assert_eq!(
            m.records
                .iter()
                .filter(|r| r.method == Method::PUT && r.path.ends_with("/resume"))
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
            raw.prepare("one", &slicer_input(dir.path()), "test", Options::default())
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
                m.state = if live == "idle" { "IDLE" } else { "PRINTING" }.into();
                if live == "offline" {
                    m.missing = true;
                }
                if live == "other" {
                    m.name = "external.gcode".into();
                    m.id += 1;
                }
            }
            let before = f.count(Method::POST).await;
            let restored = Printers::new(f.config()).unwrap().with_store(path.clone());
            restored.restore_jobs(&path).await.unwrap();
            assert_eq!(
                f.count(Method::POST).await,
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
            let after = f.count(Method::POST).await;
            assert_eq!(after, before, "{point}/{live}");
        }
    }
}

#[tokio::test]
async fn lost_start_preserves_exact_message() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = fake.backend(dir.path()).await;
    b.clear("test").await.unwrap();
    fake.shared.machine.lock().await.lost = true;
    assert_eq!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(fake.count(Method::POST).await, 1);
    assert!(fake
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .rev()
        .any(|r| r.path == "/api/v1/status"));
}

// Use a child test process so environment changes cannot race other tests.
#[tokio::test]
async fn proxy_failures_ignore_no_proxy_and_leave_direct_stop_available() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::time::timeout;
    const CHILD: &str = "PRINT_PROXY_EDGES_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "proxy_failures_ignore_no_proxy_and_leave_direct_stop_available",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(
                "NO_PROXY",
                " localhost, example.invalid:443, 127.0.0.1 , 127.0.0.1:80 ",
            )
            .env(
                "no_proxy",
                " localhost, example.invalid:443, 127.0.0.1 , 127.0.0.1:80 ",
            )
            .kill_on_drop(true);
        let output = timeout(Duration::from_secs(90), command.output())
            .await
            .unwrap()
            .unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            for secret in [
                "edge-proxy-user",
                "edge-proxy-password",
                "ZWRnZS1wcm94eS11c2Vy",
            ] {
                assert!(
                    !text.contains(secret),
                    "Child output disclosed proxy credentials"
                );
            }
        }
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    for (reply, expected) in [
        (
            None,
            "Proxy connection timed out. Check proxy availability.",
        ),
        (
            Some(b"HTTP/1.1 200".as_slice()),
            "Proxy reply failed. Check proxy availability.",
        ),
        (
            Some(b"<html>login</html>\r\n\r\n".as_slice()),
            "Proxy refused the tunnel. Check proxy configuration.",
        ),
        (
            Some(b"HTTP/1.1 407 Login\r\n\r\n".as_slice()),
            "Proxy requires authentication. Check proxy credentials.",
        ),
        (
            Some(b"HTTP/1.1 403 Forbidden\r\n\r\n".as_slice()),
            "Proxy refused the tunnel. Check proxy access rules.",
        ),
        (
            Some(b"HTTP/1.1 502 Bad Gateway\r\n\r\n".as_slice()),
            "Proxy cannot reach the printer. Check printer availability.",
        ),
    ] {
        let direct = Fake::new().await;
        {
            let mut machine = direct.shared.machine.lock().await;
            machine.state = "PRINTING".into();
            machine.id = 41;
            machine.name = "External cube.gcode".into();
        }
        let listener = synthetic_server::listen().await;
        let address = listener.local_addr().unwrap();
        let (entered, accepted) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(socket.read_u8().await.unwrap());
                assert!(header.len() < 8192);
            }
            entered.send(()).unwrap();
            // Keep the proxy pending until the direct Stop has completed.
            released.await.unwrap();
            if let Some(reply) = reply {
                socket.write_all(reply).await.unwrap();
                socket.shutdown().await.unwrap();
                let mut drain = Vec::new();
                let _ = timeout(Duration::from_secs(10), socket.read_to_end(&mut drain)).await;
            } else {
                let mut byte = [0];
                let _ = timeout(Duration::from_secs(10), socket.read(&mut byte)).await;
            }
        });
        let mut config = direct.config();
        let mut proxied = direct.config().printers.remove(0);
        proxied.id = "proxied".into();
        proxied.proxy = Some(format!(
            "http://edge-proxy-user:edge-proxy-password@{address}"
        ));
        config.printers.push(proxied);
        let backend = Arc::new(Printers::new(config).unwrap());
        // Socket events, rather than runner speed, establish the overlap.
        let clock = frozen_time::FrozenTime::new();
        let poll = tokio::spawn({
            let backend = backend.clone();
            async move { backend.printer("proxied").await.unwrap() }
        });
        timeout(Duration::from_secs(30), accepted)
            .await
            .unwrap()
            .unwrap();
        let live = backend.printer("test").await.unwrap();
        let stopped = timeout(
            Duration::from_secs(30),
            backend.stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(stopped.state, PrinterState::Idle);
        let stops = direct
            .shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| r.method == Method::DELETE && r.path == "/api/v1/job/41")
            .count();
        assert_eq!(stops, 1);
        assert!(!poll.is_finished());
        release.send(()).unwrap();
        drop(clock);
        let offline = timeout(Duration::from_secs(30), poll)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(offline.state, PrinterState::Offline);
        assert_eq!(offline.detail.as_deref(), Some(expected));
        let output = serde_json::to_string(&offline).unwrap();
        assert!(!output.contains("edge-proxy-user"));
        assert!(!output.contains("edge-proxy-password"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn optional_status_leaves_never_hide_a_printing_printer() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "PRINTING".into();
        m.name = "test.gcode".into();
    }
    for (pointer, field) in [
        ("/printer/temp_nozzle", "nozzle_temperature"),
        ("/printer/temp_bed", "bed_temperature"),
        ("/job/progress", "progress"),
        ("/job/time_remaining", "seconds_left"),
        ("/file/name", "job_name"),
    ] {
        for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
            f.shared.machine.lock().await.optional = Some((pointer.into(), replacement));
            controls::optional_list(f.config(), field).await;
        }
    }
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
        let path = slicer_input(dir.path());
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
            .filter(|r| r.method == Method::POST && r.path.starts_with("/api/v1/files/"))
            .count();
        let stops = m
            .records
            .iter()
            .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
            .count();
        assert_eq!(starts, usize::from(action != "start"), "{action}: {file}");
        assert_eq!(stops, usize::from(action != "start"), "{action}: {file}");
    };
    futures_util::future::join_all(["stop", "cancel", "start"].into_iter().flat_map(|action| {
        ["jobs.new", "queue.new", "history-pending.new"].map(|file| case(action, file))
    }))
    .await;
}

#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.state = "PRINTING".into();
            m.id = 41;
            m.name = "External cube.gcode".into();
        }
        let (dir, app) = controls::stop_app(f.config(), file);
        controls::confirmed_stop(&app, "test").await;
        let m = f.shared.machine.lock().await;
        let writes: Vec<_> = m
            .records
            .iter()
            .filter(|r| r.method != Method::GET)
            .map(|r| (r.method.clone(), r.path.clone()))
            .collect();
        assert_eq!(writes, vec![(Method::DELETE, "/api/v1/job/41".to_string())]);
        controls::unchanged(dir.path(), file);
    }
}

// Start is explicit setup. Every tested read observes a completed execution with a
// staged file, so even an accidental cleanup request is counted as a write.
async fn assert_api_read_has_no_printer_writes(uri: &str) {
    // The service accepts only generated job ids.
    const JOB: &str = "0123456789abcdef0123456789abcdef";
    use tower::ServiceExt as _;
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(
        Printers::new(fake.config())
            .unwrap()
            .with_store(dir.path().join("jobs.json")),
    );
    let safety = Safety::new(raw.clone()).with_history(dir.path().into());
    safety
        .prepare(JOB, &slicer_input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    safety.clear("test").await.unwrap();
    safety.start(JOB).await.unwrap();
    safety.flush_history().await;
    safety.save(&dir.path().join("safety.json")).await.unwrap();
    fake.shared.machine.lock().await.state = "FINISHED".into();
    fake.shared.machine.lock().await.records.clear();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    // An expired saved record must not turn a GET into remote cleanup either.
    settings.storage.keep = std::time::Duration::ZERO;
    std::fs::write(
        dir.path().join("saved.json"),
        format!(r#"{{"{JOB}":{{"created":{{"secs":0,"nanos":0}},"preview":null}}}}"#),
    )
    .unwrap();
    let app = dutchman_print::router(raw, settings);
    let response = app
        .oneshot(axum::http::Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{uri}: {}",
        String::from_utf8_lossy(&body)
    );
    let machine = fake.shared.machine.lock().await;
    let writes = machine
        .records
        .iter()
        .filter(|r| r.method != Method::GET)
        .count();
    assert_eq!(writes, 0, "{uri} sent a printer write");
    assert!(!machine.file.is_empty(), "{uri} removed the staged file");
}

#[tokio::test]
async fn get_job_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/jobs/0123456789abcdef0123456789abcdef").await;
}
#[tokio::test]
async fn get_printers_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/printers").await;
}
#[tokio::test]
async fn get_check_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/printers/test/check").await;
}
#[tokio::test]
async fn get_history_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/history").await;
}
#[tokio::test]
async fn get_history_csv_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/history?format=csv").await;
}
#[tokio::test]
async fn get_history_summary_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/history/summary").await;
}
#[tokio::test]
async fn get_queue_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/queue").await;
}
#[tokio::test]
async fn get_proposals_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/api/v1/queue/proposals").await;
}
#[tokio::test]
async fn get_health_never_writes_to_printer() {
    assert_api_read_has_no_printer_writes("/healthz").await;
}
#[tokio::test]
async fn printer_status_never_writes_to_printer() {
    let fake = Fake::new().await;
    let backend = Printers::one_shot(fake.config()).unwrap();
    backend.printer("test").await.unwrap();
    assert_eq!(
        fake.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| r.method != Method::GET)
            .count(),
        0
    );
    backend.shutdown().await.unwrap();
}

async fn assert_cli_read_has_no_printer_writes(check: bool) {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath='{}'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='prusalink'\nid='test'\nname='Test printer'\nmodel='Test model'\nurl='{}'\napi_key='secret'\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), fake.url)).unwrap();
    // The CLI refuses a config that others can read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // CLI status locates its store by the canonical configuration path.
    use std::hash::{Hash as _, Hasher as _};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(&config).unwrap().hash(&mut hash);
    let state = dir
        .path()
        .join(format!("simulation-{:016x}.printers.json", hash.finish()));
    let raw = Arc::new(Printers::new(fake.config()).unwrap());
    let backend = Safety::new(raw.clone());
    backend
        .prepare("one", &slicer_input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    backend.clear("test").await.unwrap();
    backend.start("one").await.unwrap();
    raw.save(&state).await.unwrap();
    fake.shared.machine.lock().await.state = "FINISHED".into();
    fake.shared.machine.lock().await.records.clear();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(dir.path())
        .args(if check {
            ["check", "test", "--json"]
        } else {
            ["status", "one", "--json"]
        })
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .kill_on_drop(true);
    let output = command.output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(60), output)
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fake.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| r.method != Method::GET)
            .count(),
        0
    );
    assert!(!fake.shared.machine.lock().await.file.is_empty());
}
#[tokio::test]
async fn cli_status_never_writes_to_printer() {
    assert_cli_read_has_no_printer_writes(false).await;
}
#[tokio::test]
async fn cli_check_never_writes_to_printer() {
    assert_cli_read_has_no_printer_writes(true).await;
}

#[tokio::test]
async fn print_panel_read_endpoints_never_write_to_printer() {
    // The panel is an external API consumer; exercise the reads it can use here.
    for uri in [
        "/api/v1/printers",
        "/api/v1/jobs/0123456789abcdef0123456789abcdef",
        "/api/v1/queue",
        "/api/v1/queue/proposals",
        "/api/v1/history",
    ] {
        assert_api_read_has_no_printer_writes(uri).await;
    }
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
            &slicer_input(dir.path()),
            action,
        )
        .await;
        f.shared.machine.lock().await.hold_reply = true;

        case.drain(&f.shared.entered, &f.shared.release, "test", action)
            .await;
        assert_eq!(
            f.shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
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
                &slicer_input(dir.path()),
                action,
                boundary,
            )
            .await;
            let drain = case.drain(&pending.entered, &pending.release, "test", action);
            // No protocol Stop has been sent before the boundary is released.
            assert_eq!(
                f.shared
                    .machine
                    .lock()
                    .await
                    .records
                    .iter()
                    .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
                    .count(),
                0
            );
            drain.await;
            assert_eq!(
                f.shared
                    .machine
                    .lock()
                    .await
                    .records
                    .iter()
                    .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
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
            &slicer_input(dir.path()),
            "stop",
        )
        .await;
        let pause = if pause_pending {
            f.shared.machine.lock().await.hold_reply = true;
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
            f.shared
                .machine
                .lock()
                .await
                .records
                .iter()
                .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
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

#[path = "helpers/sliced.rs"]
mod sliced;

#[tokio::test]
async fn sliced_gcode_starts_and_stops_without_a_slicer() {
    let f = Fake::new().await;
    let started = sliced::start(f.config()).await;
    // Refused files reached no printer, and Start uploaded the good one once.
    assert_eq!(f.count(Method::PUT).await, 1);
    sliced::stop(&started).await;
    assert_eq!(f.count(Method::PUT).await, 1);
}

/// Prepares these `.bgcode` bytes for the mock printer, without a slicer run.
async fn prepare_binary(
    fake: &Fake,
    dir: &Path,
    bytes: &[u8],
) -> (Arc<Safety>, Result<(), String>) {
    let input = dir.join("input.bgcode");
    std::fs::write(&input, bytes).unwrap();
    let printers = Printers::new(sliced::named(fake.config())).unwrap();
    let backend = Arc::new(Safety::new(Arc::new(printers)));
    let result = backend
        .prepare("one", &input, "test", Options::default())
        .await
        .map(drop)
        .map_err(|error| error.to_string());
    (backend, result)
}

#[tokio::test]
async fn binary_gcode_is_sent_as_it_is_with_its_own_ending_and_stops() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let bytes = sliced::bgcode::file(sliced::bgcode::COMMANDS);
    let (b, prepared) = prepare_binary(&fake, dir.path(), &bytes).await;
    prepared.unwrap();
    assert!(
        b.start("one").await.is_err(),
        "Start still needs the bed check"
    );
    b.clear("test").await.unwrap();
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    let m = fake.shared.machine.lock().await;
    let upload = m
        .records
        .iter()
        .find(|r| r.method == Method::PUT && r.path.starts_with("/api/v1/files/"))
        .unwrap();
    assert!(upload.path.ends_with(".bgcode"), "{}", upload.path);
    assert_eq!(upload.headers["Content-Type"], "application/octet-stream");
    assert_eq!(upload.headers["Print-After-Upload"], "?0");
    assert_eq!(upload.body.as_ref(), bytes);
    assert!(m
        .records
        .iter()
        .any(|r| r.method == Method::DELETE && r.path == "/api/v1/job/41"));
}

#[tokio::test]
async fn binary_gcode_gets_the_nozzle_checks_of_text_gcode() {
    use sliced::bgcode as make;
    let commands = || make::gcode(make::COMMANDS, make::DEFLATE, 1);
    for (printer, expected) in [
        ("nozzle_diameter=0.6\n", "0.6 mm"),
        (
            "printer_model=Example MK9\n",
            "add the comment line ; nozzle_diameter = 0.4",
        ),
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let bytes = make::file_with(printer, commands());
        let (_, prepared) = prepare_binary(&fake, dir.path(), &bytes).await;
        let error = prepared.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn changed_binary_gcode_or_nozzle_after_review_is_not_sent() {
    for mode in ["bytes", "nozzle"] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let bytes = sliced::bgcode::file(sliced::bgcode::COMMANDS);
        let (b, prepared) = prepare_binary(&fake, dir.path(), &bytes).await;
        prepared.unwrap();
        b.clear("test").await.unwrap();
        if mode == "bytes" {
            let other = sliced::bgcode::file("G28\n");
            std::fs::write(dir.path().join("input.bgcode"), other).unwrap();
        } else {
            fake.shared.machine.lock().await.info["nozzle_diameter"] = json!(0.6);
        }
        let error = b.start("one").await.unwrap_err().to_string();
        let expected = if mode == "bytes" { "changed" } else { "nozzle" };
        assert!(error.contains(expected), "{error}");
        assert_eq!(fake.count(Method::PUT).await, 0);
        assert_eq!(fake.count(Method::POST).await, 0);
    }
}

#[tokio::test]
async fn sliced_gcode_sends_the_bytes_that_were_checked() {
    let f = Fake::new().await;
    sliced::sends_the_checked_bytes(f.config(), "GET /api/v1/storage").await;
}

#[tokio::test]
async fn stop_reaches_a_live_job_while_busy_in_error_or_unnamed() {
    for (state, reported, change) in [
        ("BUSY", "busy", ("/job", Some(json!({"id":41})))),
        ("ERROR", "error", ("/job", Some(json!({"id":41})))),
        ("PRINTING", "printing", ("/file/name", None)),
    ] {
        let f = Fake::new().await;
        {
            let mut m = f.shared.machine.lock().await;
            m.state = state.into();
            m.id = 41;
            m.name = "External cube.gcode".into();
            m.optional = Some((change.0.into(), change.1));
        }
        let (_dir, app) = controls::stop_app(f.config(), None);
        controls::confirmed_stop_while(&app, "test", reported).await;
        let m = f.shared.machine.lock().await;
        let deletes: Vec<_> = m
            .records
            .iter()
            .filter(|r| r.method == Method::DELETE)
            .map(|r| r.path.as_str())
            .collect();
        assert_eq!(deletes, ["/api/v1/job/41"], "{state}");
    }
}

#[tokio::test]
async fn stop_for_a_job_that_is_gone_says_nothing_was_sent() {
    let f = Fake::new().await;
    {
        let mut m = f.shared.machine.lock().await;
        m.state = "ERROR".into();
        m.id = 41;
        m.optional = Some(("/job".into(), None));
    }
    let b = Printers::new(f.config()).unwrap();
    let error = b.stop("test", "41", "gone.gcode", None).await.unwrap_err();
    assert!(
        matches!(error, dutchman_print::backend::Error::NotSent(ref m) if m.contains("Nothing was sent")),
        "{error}"
    );
    let m = f.shared.machine.lock().await;
    assert!(m.records.iter().all(|r| r.method != Method::DELETE));
}

#[tokio::test]
async fn stop_reaches_a_job_print_started_when_its_name_is_missing() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let backend = f.backend(dir.path()).await;
    backend.clear("test").await.unwrap();
    backend.start("one").await.unwrap();
    f.shared.machine.lock().await.optional = Some(("/file/name".into(), None));
    let live = backend.printer("test").await.unwrap();
    assert_eq!(live.job_name, None);
    let identity = live.job_id.unwrap();
    // A name that no longer matches the reviewed one is still a changed job.
    assert!(matches!(
        backend
            .stop("test", &identity, "reviewed.gcode", None)
            .await,
        Err(dutchman_print::backend::Error::NotSent(_))
    ));
    let stopped = backend.stop("test", &identity, "", None).await.unwrap();
    assert_eq!(stopped.state, PrinterState::Idle);
    let path = format!("/api/v1/job/{identity}");
    let m = f.shared.machine.lock().await;
    let sent = m
        .records
        .iter()
        .filter(|r| r.method == Method::DELETE && r.path == path)
        .count();
    assert_eq!(sent, 1);
}

#[tokio::test]
async fn binary_gcode_for_another_model_or_with_a_split_line_is_not_prepared() {
    use sliced::bgcode as make;
    let commands = || make::gcode(make::COMMANDS, make::HEATSHRINK_12, 2);
    let named = |model: &str| format!("printer_model={model}\nnozzle_diameter=0.4\n");
    let two = make::container(&[
        make::metadata(make::PRINTER_METADATA, &named("Test model")),
        make::metadata(make::PRINT_METADATA, make::PRINT),
        make::metadata(make::SLICER_METADATA, "printer_model=Other XL\n"),
        commands(),
    ]);
    let split = make::gcode("G28\r T1\n", make::NONE, 0);
    for (bytes, expected) in [
        (
            make::file_with(&named("Other XL"), commands()),
            Some("\"Other XL\""),
        ),
        (two, Some("\"Other XL\"")),
        (make::file_with(make::PRINTER, split), Some("line break")),
        // The printer's `model`, then a name in its `sliced_for`.
        (make::file_with(&named("Test model"), commands()), None),
        (make::file_with(make::PRINTER, commands()), None),
    ] {
        let fake = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let (_, prepared) = prepare_binary(&fake, dir.path(), &bytes).await;
        match expected {
            Some(expected) => {
                let error = prepared.unwrap_err();
                assert!(error.contains(expected), "{error}");
            }
            None => prepared.unwrap(),
        }
        assert_eq!(fake.count(Method::PUT).await, 0);
    }
}

#[tokio::test]
async fn text_and_binary_gcode_must_fit_the_build_volume() {
    use sliced::bgcode as make;
    const INSIDE: &str = "G28\nG90\nM83\nG1 X5 Y5 Z5\nG1 X150 E3\n";
    let outside = INSIDE.replace("X150", "X300");
    let unclear = INSIDE.replace("G90\n", "G54\n");
    let settings = "; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";
    for (commands, expected) in [
        (
            INSIDE,
            "fit this printer's build volume of 250 x 210 x 220 mm.",
        ),
        (
            &outside,
            "extrudes at X 300 mm, but this printer's build volume ends at X 250 mm",
        ),
        (
            &unclear,
            "could not be compared with this printer's build volume: line ",
        ),
    ] {
        for (name, bytes) in [
            ("input.gcode", format!("{commands}{settings}").into_bytes()),
            ("input.bgcode", make::file(commands)),
        ] {
            let fake = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join(name);
            std::fs::write(&input, bytes).unwrap();
            let mut config = sliced::named(fake.config());
            config.printers[0].build_volume = Some(vec![250.0, 210.0, 220.0]);
            let printers = Printers::new(config).unwrap();
            let prepared = printers
                .prepare("one", &input, "test", Options::default())
                .await;
            let refused = commands == outside;
            let text = match prepared {
                Ok(estimate) if !refused => estimate.note.unwrap(),
                Err(error) if refused => error.to_string(),
                other => panic!("{name}: {other:?}"),
            };
            assert!(text.contains(expected), "{name}: {text}");
            assert!(refused || !text.contains("volume or material"), "{text}");
            assert_eq!(printers.job("one").await.is_err(), refused);
            assert_eq!(fake.count(Method::PUT).await, 0);
        }
    }
}

/// A job reviewed for one build volume is not started once the setting differs.
#[tokio::test]
async fn a_changed_build_volume_needs_a_new_review() {
    let fake = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("jobs.json");
    let input = dir.path().join("input.gcode");
    std::fs::write(&input, sliced::GCODE).unwrap();
    let config = |size: Option<f64>| {
        let mut config = sliced::named(fake.config());
        config.printers[0].build_volume = size.map(|size| vec![size, 210.0, 220.0]);
        config
    };
    let first = Printers::new(config(Some(250.0)))
        .unwrap()
        .with_store(store.clone());
    first
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    drop(first);
    for (size, starts) in [(Some(180.0), false), (None, false), (Some(250.0), true)] {
        let printers = Printers::new(config(size))
            .unwrap()
            .with_store(store.clone());
        printers.restore(&store).await.unwrap();
        let result = printers.start("one").await;
        if starts {
            assert_eq!(result.unwrap().state, JobState::Printing);
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("changed. Prepare and review"), "{error}");
            assert_eq!(fake.count(Method::PUT).await, 0);
        }
    }
}

#[path = "helpers/twin.rs"]
mod twin;

#[tokio::test]
async fn a_shared_file_waits_until_both_printers_have_a_setup_name() {
    let (a, b) = (Fake::new().await, Fake::new().await);
    for named in [0, 1] {
        twin::waits_without_setup(twin::pair(a.config(), b.config()), named).await;
    }
}

#[tokio::test]
async fn an_identical_twin_starts_a_shared_file_only_on_dispatch() {
    async fn changes(f: &Fake) -> usize {
        let machine = f.shared.machine.lock().await;
        machine
            .records
            .iter()
            .filter(|r| r.method != Method::GET)
            .count()
    }
    let (a, b) = (Fake::new().await, Fake::new().await);
    let offered = twin::offer(twin::pair(a.config(), b.config())).await;
    assert_eq!((changes(&a).await, changes(&b).await), (0, 0));
    offered.dispatch().await;
    assert_eq!(changes(&a).await, 0);
    assert!(changes(&b).await > 0);
}
