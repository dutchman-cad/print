//! The build volume setting from the command line and the job API, with simulated printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{body::Body, http::Request, Router};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use tower::ServiceExt as _;

#[path = "helpers/bgcode.rs"]
mod bgcode;

const CONFIG: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example MK9'\nbuild_volume=[250, 210, 220]\n";
const COMMANDS: &str = "G28\nG90\nM83\nG1 X5 Y5 Z5\nG1 X150 E3\n";
const MODEL: &str = "; printer_model = Example MK9\n";
const FITS: &str = "This file was sliced elsewhere. Print did not choose its settings and has not compared it with this printer's material. The file names the printer model \"Example MK9\", which matches this printer. Its extruding moves fit this printer's build volume of 250 x 210 x 220 mm. Travel moves and the printer's own macros were not compared.";
const REFUSED: &str = "Line 5 of the G-code extrudes at X 300 mm, but this printer's build volume ends at X 250 mm, so the file was not prepared. Slice it with a profile for this printer. If the printer can print there, correct build_volume or build_volume_origin for printer demo in the configuration file, restart Print, and add the file again.";
const UNKNOWN: &str = "The file could not be compared with this printer's build volume: line 2 changes the coordinates or the kind of move in a way that Print does not follow.";

fn cli(root: &Path, config: &str, args: &[&str]) -> Output {
    let path = root.join("config.toml");
    std::fs::write(&path, config).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(path)
        .arg("--data-dir")
        .arg(root.join("data"))
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn app(root: &Path, config: &str) -> Router {
    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str(config).unwrap(),
        Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = root.to_path_buf();
    settings.storage.min_free = 0;
    dutchman_print::router(Arc::new(backend), settings)
}

async fn send(app: &Router, path: &str, content_type: &str, bytes: Vec<u8>) -> (u16, Value) {
    let request = Request::post(path)
        .header("content-type", content_type)
        .header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(Body::from(bytes))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn uploads_that_do_not_fit_are_refused_and_the_question_says_what_was_compared() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG);
    let path = "/api/v1/jobs?printer=demo";
    for (content_type, make) in [
        (
            "text/x.gcode",
            (|commands: &str| format!("{commands}{MODEL}").into_bytes()) as fn(&str) -> Vec<u8>,
        ),
        ("application/x-bgcode", bgcode::file),
    ] {
        let outside = COMMANDS.replace("X150", "X300");
        let (status, error) = send(&app, path, content_type, make(&outside)).await;
        assert_eq!(status, 409, "{error}");
        let error = error["error"].as_str().unwrap();
        // Unpacked text starts with the settings blocks, so its line numbers differ.
        let after_line = |text: &str| text.split_once(" of the G-code").unwrap().1.to_owned();
        assert_eq!(after_line(error), after_line(REFUSED));

        let (status, job) = send(&app, path, content_type, make(COMMANDS)).await;
        assert_eq!(status, 201, "{job}");
        assert_eq!(job["estimate"]["note"], FITS);
        let json = "application/json";
        let ask = json!({"action":"clear","printer":"demo"}).to_string();
        let (_, asked) = send(&app, "/api/v1/confirmations", json, ask.into()).await;
        let answer = json!({"confirmation":asked["id"]}).to_string();
        let clear = "/api/v1/printers/demo/clear";
        let (status, cleared) = send(&app, clear, json, answer.into()).await;
        assert_eq!(status, 204, "{cleared}");
        let ask = json!({"action":"start","printer":"demo","job":job["id"]}).to_string();
        let (status, question) = send(
            &app,
            "/api/v1/confirmations",
            "application/json",
            ask.into(),
        )
        .await;
        assert_eq!(status, 201, "{question}");
        let question = question["summary"].as_str().unwrap();
        assert!(question.ends_with(FITS), "{question}");

        let unknown = COMMANDS.replace("G90\n", "G54\n").replace("X150", "X300");
        let (status, job) = send(&app, path, content_type, make(&unknown)).await;
        assert_eq!(status, 201, "{job}");
        let note = job["estimate"]["note"].as_str().unwrap();
        assert!(note.contains("could not be compared with this printer's build volume"));
        assert!(!note.contains("fit"), "{note}");
    }
}

#[test]
fn the_command_line_says_the_same_and_changes_nothing_without_the_setting() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("part.gcode");
    let args = ["check", "demo", "--prepare", file.to_str().unwrap()];
    let run = |config: &str, commands: &str| {
        std::fs::write(&file, format!("{commands}{MODEL}")).unwrap();
        let out = cli(root.path(), config, &args);
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    };
    let outside = COMMANDS.replace("X150", "X300");
    let (ok, text) = run(CONFIG, COMMANDS);
    assert!(ok && text.contains(FITS), "{text}");
    let (ok, text) = run(CONFIG, &outside);
    assert!(!ok && text.contains(REFUSED), "{text}");
    let (ok, text) = run(CONFIG, &outside.replace("G90\n", "G54\n"));
    assert!(ok && text.contains(UNKNOWN), "{text}");
    let (ok, text) = run(&CONFIG.replace("build_volume=", "# "), &outside);
    assert!(ok, "{text}");
    assert!(
        text.contains("not compared it with this printer's build volume or material."),
        "{text}"
    );
}

#[test]
fn config_check_shows_the_volume_only_when_it_is_set() {
    let root = tempfile::tempdir().unwrap();
    let delta = format!("{CONFIG}build_volume_origin=[-125, -105]\n");
    for (config, shown) in [
        (CONFIG.to_owned(), Some("250 x 210 x 220 mm")),
        (delta, Some("250 x 210 x 220 mm from X -125, Y -105")),
        (CONFIG.replace("build_volume=", "# "), None),
    ] {
        let out = cli(root.path(), &config, &["config-check", "--json"]);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["printers"][0]["build_volume"].as_str(), shown);
        let out = cli(root.path(), &config, &["config-check"]);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(text.contains("; build volume "), shown.is_some(), "{text}");
    }
}

/// A file Print sliced itself is compared too. The fake slicer writes no extruding move.
#[test]
fn a_fresh_slice_is_compared_too() {
    let root = tempfile::tempdir().unwrap();
    let slicer = format!(
        "kind='simulated'\nslice=true\n[slicer]\nkind='prusaslicer'\npath={}\n",
        serde_json::to_string(env!("CARGO_BIN_EXE_dutchman-fake-slicer")).unwrap()
    );
    let config = CONFIG.replace("kind='simulated'\n", &slicer)
        + "printer_profile='M'\nprint_profile='D'\nfilament_profile='P'\n";
    let file = root.path().join("part.stl");
    std::fs::write(
        &file,
        "solid part\nfacet normal 0 0 1\n outer loop\n  vertex 0 0 0\n  vertex 10 0 0\n  vertex 0 10 0\n endloop\nendfacet\nendsolid part\n",
    )
    .unwrap();
    let args = ["check", "demo", "--prepare", file.to_str().unwrap()];
    let out = cli(root.path(), &config, &args);
    let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(
        text.contains("build volume: Print sees no extruding moves in it."),
        "{text}"
    );
}
