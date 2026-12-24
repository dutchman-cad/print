//! Two mock printers of one kind, and a sliced file for one of them that the other may take.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::Body,
    http::{Method, Request},
    Router,
};
use dutchman_print::{config::Config, printers::Printers};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

const GCODE: &str = "; estimated printing time (normal mode) = 2m 3s\nT0\nG1 X0\n; filament used [mm] = 450\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";

/// The first config's printer, `test`, and the second's, `twin`, set up alike.
pub fn pair(mut config: Config, mut second: Config) -> Config {
    let mut twin = second.printers.remove(0);
    twin.id = "twin".into();
    twin.name = "Twin".into();
    config.printers.push(twin);
    config.slicer = None;
    for printer in &mut config.printers {
        printer.slicer = Some("none".into());
        printer.printer_profile = None;
        printer.print_profile = None;
        printer.model = "Example MK9".into();
        printer.filament_profile = Some("PLA".into());
        printer.build_volume = Some(vec![250.0, 210.0, 220.0]);
        printer.setup = Some("shelf".into());
        printer.nozzle_type = Some("brass".into());
        printer.plate_type = Some("Textured PEI Plate".into());
    }
    config
}

/// A file that is queued and reviewed for `twin`, and not yet dispatched.
pub struct Offered {
    app: Router,
    entry: String,
    confirmation: Value,
    _dir: tempfile::TempDir,
}

async fn send(app: &Router, method: Method, path: &str, kind: &str, body: String) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", kind)
        .header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(Body::from(body))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn post(app: &Router, path: &str, body: Value) -> (u16, Value) {
    send(
        app,
        Method::POST,
        path,
        "application/json",
        body.to_string(),
    )
    .await
}

/// Adds the file for `test`, queues it for this target, and says that the bed of `twin` is
/// clear. Returns the entry and what the queue proposes for it.
async fn queued(config: Config, target: &str) -> (Router, String, Value, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings);
    let path = "/api/v1/jobs?printer=test&name=part.gcode";
    let (status, job) = send(&app, Method::POST, path, "text/x.gcode", GCODE.into()).await;
    assert_eq!(status, 201, "{job}");
    let body = json!({"job":job["id"],"target":target});
    let (status, entry) = post(&app, "/api/v1/queue", body).await;
    assert_eq!(status, 201, "{entry}");
    let entry = entry["id"].as_str().unwrap().to_owned();
    let ask = json!({"action":"clear","printer":"twin"});
    let (status, asked) = post(&app, "/api/v1/confirmations", ask).await;
    assert_eq!(status, 201, "{asked}");
    let body = json!({"confirmation":asked["id"]});
    let (status, reply) = post(&app, "/api/v1/printers/twin/clear", body).await;
    assert_eq!(status, 204, "{reply}");
    let path = "/api/v1/queue/proposals";
    let (status, proposals) =
        send(&app, Method::GET, path, "application/json", String::new()).await;
    assert_eq!(status, 200, "{proposals}");
    (app, entry, proposals[0].clone(), dir)
}

/// A kind that does not report all of its settings: the file waits unless both have a `setup`.
/// Only the first `named` printers keep theirs.
#[allow(dead_code)] // Not every kind needs it.
pub async fn waits_without_setup(mut config: Config, named: usize) {
    for printer in config.printers.iter_mut().skip(named) {
        printer.setup = None;
    }
    let (_app, _, proposal, _dir) = queued(config, "twin").await;
    let reason = proposal["reason"].as_str().unwrap();
    assert!(reason.contains("the firmware setup of printer"), "{reason}");
}

/// Adds the file and takes every step up to Dispatch.
pub async fn offer(config: Config) -> Offered {
    let (app, entry, proposal, dir) = queued(config, "any").await;
    assert_eq!(proposal["printer"], "twin", "{proposal}");
    let path = format!("/api/v1/queue/{entry}/confirmations");
    let (status, asked) = post(&app, &path, json!({"printer":"twin"})).await;
    assert_eq!(status, 201, "{asked}");
    let question = asked["summary"].as_str().unwrap();
    assert!(
        question.contains("loaded filament is \"PLA\""),
        "{question}"
    );
    // Dispatch without the person's confirmation is refused.
    let path = format!("/api/v1/queue/{entry}/dispatch");
    let wrong = json!({"confirmation":"0".repeat(32)});
    let (status, reply) = post(&app, &path, wrong).await;
    assert!(status >= 400, "{status} {reply}");
    Offered {
        app,
        entry,
        confirmation: asked["id"].clone(),
        _dir: dir,
    }
}

impl Offered {
    /// The person's click.
    pub async fn dispatch(&self) {
        let path = format!("/api/v1/queue/{}/dispatch", self.entry);
        let body = json!({"confirmation":self.confirmation});
        let (status, job) = post(&self.app, &path, body).await;
        assert_eq!(status, 200, "{job}");
        assert_eq!(job["printer"], "twin");
        assert_eq!(job["state"], "printing");
    }
}
