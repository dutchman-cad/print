//! One shared flow for a file that is already sliced, through the job API of each mock printer.
use axum::{
    body::Body,
    http::{Method, Request},
    Router,
};
use dutchman_print::{config::Config, printers::Printers};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

#[path = "bgcode.rs"]
pub mod bgcode;

/// As a slicer window exports it, for a 0.4 mm nozzle and tool 0.
pub const GCODE: &str = "; estimated printing time (normal mode) = 2m 3s\nT0\nG1 X0\n; filament used [mm] = 450\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";

/// Removes every slicer setting from a mock's config.
fn without_slicer(mut config: Config) -> Config {
    config.slicer = None;
    for printer in &mut config.printers {
        printer.slicer = Some("none".into());
        printer.printer_profile = None;
        printer.print_profile = None;
        printer.filament_profile = None;
    }
    config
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
    let model = config.printers[0].model.clone();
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
        "model, build volume, or material",
        "names the printer model 'Example MK9'",
        &format!("configured as '{model}'"),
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
