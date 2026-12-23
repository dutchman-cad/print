//! One shared flow for a file that is already sliced, through the job API of each mock printer.
use axum::{
    body::Body,
    http::{Method, Request},
    Router,
};
use dutchman_print::{config::Config, printers::Printers};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;

#[path = "bgcode.rs"]
pub mod bgcode;

/// As a slicer window exports it, for a 0.4 mm nozzle and tool 0.
pub const GCODE: &str = "; estimated printing time (normal mode) = 2m 3s\nT0\nG1 X0\n; filament used [mm] = 450\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";

/// Says that the file's printer model is the first printer of this config.
pub fn named(mut config: Config) -> Config {
    config.printers[0].sliced_for = vec!["Example MK9".into()];
    config
}

/// Removes every slicer setting from a mock's config.
fn without_slicer(mut config: Config) -> Config {
    config.slicer = None;
    for printer in &mut config.printers {
        printer.slicer = Some("none".into());
        printer.printer_profile = None;
        printer.print_profile = None;
        printer.filament_profile = None;
    }
    named(config)
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", content_type)
        .header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(body.into())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// Asks, then confirms. Returns the question and the reply.
async fn act(app: &Router, action: &str, job: Option<&str>) -> (String, Value) {
    let ask = json!({"action":action,"printer":"test","job":job}).to_string();
    let json = "application/json";
    let (status, challenge) = send(app, Method::POST, "/api/v1/confirmations", json, ask).await;
    assert_eq!(status, 201, "{action}: {challenge}");
    let path = job.map_or(format!("/api/v1/printers/test/{action}"), |id| {
        format!("/api/v1/jobs/{id}/{action}")
    });
    let confirmed = json!({"confirmation":challenge["id"]}).to_string();
    let (status, reply) = send(app, Method::POST, &path, json, confirmed).await;
    assert!((200..300).contains(&status), "{action}: {status} {reply}");
    (challenge["summary"].as_str().unwrap().into(), reply)
}

pub struct Started {
    pub app: Router,
    job: String,
    _dir: tempfile::TempDir,
}

/// Refuses each unusable file, then prepares a good one without any slicer and starts it.
pub async fn start(config: Config) -> Started {
    let config = without_slicer(config);
    let config_kind = config.printers[0]
        .kind
        .clone()
        .unwrap_or("prusalink".into());
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings);
    let upload = |query: &'static str, bytes: Vec<u8>| {
        let app = app.clone();
        async move {
            let path = format!("/api/v1/jobs?printer=test&name=part.gcode{query}");
            send(&app, Method::POST, &path, "text/x.gcode", bytes).await
        }
    };
    for (query, bytes, status, message) in [
        ("", GCODE.replace("0.4", "0.8").into_bytes(), 409, "0.8 mm"),
        (
            "",
            GCODE.replace("; nozzle_diameter = 0.4\n", "").into_bytes(),
            409,
            "add the comment line ; nozzle_diameter = 0.4",
        ),
        (
            "",
            b"GCDE\x01\0\0\0".to_vec(),
            400,
            "This is not text G-code.",
        ),
        (
            "&print_profile=Draft",
            GCODE.into(),
            409,
            "slicer presets do not apply",
        ),
        (
            "",
            GCODE.replace("Example MK9", "Other XL").into_bytes(),
            409,
            "sliced_for = [\"Example MK9\", \"Other XL\"]",
        ),
    ] {
        let (actual, reply) = upload(query, bytes).await;
        assert_eq!(actual, status, "{message}: {reply}");
        let error = reply["error"].as_str().unwrap();
        assert!(error.contains(message), "{error}");
        let folders = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_dir())
            .count();
        assert_eq!(folders, 0, "{message}");
    }
    if config_kind != "prusalink" {
        let path = "/api/v1/jobs?printer=test&name=part.bgcode";
        let bytes = bgcode::file("T0\nG1 X0\n");
        let (status, reply) = send(&app, Method::POST, path, "application/x-bgcode", bytes).await;
        assert_eq!(status, 409, "{reply}");
        let error = reply["error"].as_str().unwrap();
        assert!(error.starts_with("This is not text G-code."), "{error}");
    }
    let (status, job) = upload("", GCODE.into()).await;
    assert_eq!(status, 201, "{job}");
    assert_eq!(job["estimate"]["sliced"], true);
    assert_eq!(job["estimate"]["seconds"], 123);
    assert_eq!(job["estimate"]["filament_mm"], 450.0);
    let id = job["id"].as_str().unwrap().to_owned();
    // Start still needs the bed check, then its own confirmation.
    let ask = json!({"action":"start","printer":"test","job":id}).to_string();
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/confirmations",
        "application/json",
        ask,
    )
    .await;
    assert_eq!(status, 409);
    act(&app, "clear", None).await;
    let (question, started) = act(&app, "start", Some(&id)).await;
    for part in [
        "was sliced elsewhere",
        "build volume or material",
        "names the printer model \"Example MK9\", which matches this printer",
    ] {
        assert!(question.contains(part), "{question}");
    }
    assert_eq!(started["state"], "printing");
    Started {
        app,
        job: id,
        _dir: dir,
    }
}

/// Stops the print with the printer's Stop, or by cancelling the job where that is the Stop.
pub async fn stop(started: &Started) {
    let app = &started.app;
    let (_, printers) = send(
        app,
        Method::GET,
        "/api/v1/printers",
        "application/json",
        Body::empty(),
    )
    .await;
    let controls = printers[0]["controls"].as_array().unwrap();
    if controls.contains(&json!("stop")) {
        act(app, "stop", None).await;
    } else {
        let (_, job) = act(app, "cancel", Some(&started.job)).await;
        assert_eq!(job["state"], "cancelled");
    }
}

/// Forwards to a mock printer and keeps what was sent. Once armed, it rewrites `file` when the
/// request for `marker` passes, before the mock can answer it.
struct Tap {
    armed: Arc<AtomicBool>,
    swapped: Arc<AtomicBool>,
    file: Arc<Mutex<Option<(PathBuf, String)>>>,
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Tap {
    async fn front(config: &mut Config, marker: &'static str) -> Self {
        let url = config.printers[0].url.clone().unwrap();
        let (scheme, rest) = url.split_once("://").unwrap();
        let (mock, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let front = listener.local_addr().unwrap();
        config.printers[0].url = Some(format!("{scheme}://{front}{path}"));
        let mock = mock.to_owned();
        let tap = Self {
            armed: Arc::default(),
            swapped: Arc::default(),
            file: Arc::default(),
            sent: Arc::default(),
        };
        let (armed, swapped, file, sent) = (
            tap.armed.clone(),
            tap.swapped.clone(),
            tap.file.clone(),
            tap.sent.clone(),
        );
        tokio::spawn(async move {
            loop {
                let (client, _) = listener.accept().await.unwrap();
                let server = tokio::net::TcpStream::connect(&mock).await.unwrap();
                let (mut from_client, mut to_client) = client.into_split();
                let (mut from_server, mut to_server) = server.into_split();
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
                });
                let (armed, swapped, file, sent) =
                    (armed.clone(), swapped.clone(), file.clone(), sent.clone());
                let at = {
                    let mut sent = sent.lock().unwrap();
                    sent.push(Vec::new());
                    sent.len() - 1
                };
                tokio::spawn(async move {
                    let mut chunk = vec![0; 16 << 10];
                    loop {
                        let read = from_client.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            let _ = to_server.shutdown().await;
                            return;
                        }
                        let found = {
                            let mut sent = sent.lock().unwrap();
                            let start = sent[at].len().saturating_sub(marker.len());
                            sent[at].extend_from_slice(&chunk[..read]);
                            find(&sent[at][start..], marker.as_bytes()).is_some()
                        };
                        if found && armed.load(Ordering::SeqCst) {
                            if let Some((path, contents)) = file.lock().unwrap().take() {
                                std::fs::write(path, contents).unwrap();
                                swapped.store(true, Ordering::SeqCst);
                            }
                        }
                        if to_server.write_all(&chunk[..read]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        tap
    }
}

fn find(bytes: &[u8], part: &[u8]) -> Option<usize> {
    bytes.windows(part.len()).position(|window| window == part)
}

/// Starts a file with accented comments while the stored file is rewritten after Print has
/// checked it and before it sends it. The mock gets what was checked, byte for byte.
pub async fn sends_the_checked_bytes(config: Config, marker: &'static str) {
    let mut config = without_slicer(config);
    let tap = Tap::front(&mut config, marker).await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings);
    let gcode = format!(
        "{GCODE}; filament_settings_id = \"PLA Wei\u{df} 210 \u{b0}C\" ; d\u{e9}j\u{e0}\r\n"
    );
    let path = "/api/v1/jobs?printer=test&name=part.gcode";
    let (status, job) = send(&app, Method::POST, path, "text/x.gcode", gcode.clone()).await;
    assert_eq!(status, 201, "{job}");
    let id = job["id"].as_str().unwrap();
    act(&app, "clear", None).await;
    let stored = dir.path().join(id).join("input.gcode");
    *tap.file.lock().unwrap() = Some((stored, gcode.replace("X0", "X9")));
    tap.armed.store(true, Ordering::SeqCst);
    let (_, started) = act(&app, "start", Some(id)).await;
    assert_eq!(started["state"], "printing");
    assert!(
        tap.swapped.load(Ordering::SeqCst),
        "{marker} was not asked for"
    );
    let sent = tap.sent.lock().unwrap();
    assert!(sent.iter().all(|s| find(s, b"G1 X9").is_none()));
    let body = [b"\r\n\r\n", gcode.as_bytes()].concat();
    let exact = sent.iter().any(|stream| {
        find(stream, &body).is_some_and(|at| {
            let after = &stream[at + body.len()..];
            after.is_empty()
                || ["\r\n--", "GET ", "POST ", "PUT ", "DELETE "]
                    .iter()
                    .any(|next| after.starts_with(next.as_bytes()))
        })
    });
    assert!(exact, "The mock did not get exactly the checked bytes");
}

/// A sliced job is bound to the printer's model and `sliced_for` as they were at review.
#[allow(dead_code)]
pub async fn setup_change_refuses_start(config: Config) {
    let config = without_slicer(config);
    let changes: [fn(&mut Config); 3] = [
        |c| c.printers[0].model.push_str(" changed"),
        |c| c.printers[0].sliced_for.push("Another".into()),
        |c| c.printers[0].sliced_for.clear(),
    ];
    for change in changes {
        let dir = tempfile::tempdir().unwrap();
        let settings = || {
            let mut settings = dutchman_print::ServerConfig::default();
            settings.storage.data_dir = dir.path().into();
            settings.storage.min_free = 0;
            settings
        };
        let mut config = dutchman_print::config::Config {
            backend: dutchman_print::config::Backend {
                kind: config.backend.kind.clone(),
                slice: config.backend.slice,
            },
            slicer: None,
            slicers: config.slicers.clone(),
            printers: config.printers.clone(),
        };
        let job = {
            let copy = dutchman_print::config::Config {
                backend: dutchman_print::config::Backend {
                    kind: config.backend.kind.clone(),
                    slice: config.backend.slice,
                },
                slicer: None,
                slicers: config.slicers.clone(),
                printers: config.printers.clone(),
            };
            let app = dutchman_print::router(Arc::new(Printers::new(copy).unwrap()), settings());
            let path = "/api/v1/jobs?printer=test&name=part.gcode";
            let (status, job) = send(&app, Method::POST, path, "text/x.gcode", GCODE).await;
            assert_eq!(status, 201, "{job}");
            job["id"].as_str().unwrap().to_owned()
        };
        change(&mut config);
        let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings());
        act(&app, "clear", None).await;
        let ask = json!({"action":"start","printer":"test","job":job}).to_string();
        let path = "/api/v1/confirmations";
        let (status, reply) = send(&app, Method::POST, path, "application/json", ask).await;
        assert_eq!(status, 409, "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("changed"),
            "{reply}"
        );
    }
}
