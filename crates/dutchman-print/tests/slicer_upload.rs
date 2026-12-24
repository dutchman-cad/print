//! A slicer's own "Upload" button: the two routes under `/slicer`, with simulated printers only.
//! No real slicer has been tried yet.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{body::Body, http::Request, Router};
use dutchman_print::{config::Config, slicer_upload::Keys, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt as _;

#[path = "helpers/bgcode.rs"]
mod bgcode;

const DEMO_KEY: &str = "synthetic-demo-key-0001";
const TWIN_KEY: &str = "synthetic-twin-key-0002";
const BAMBU_KEY: &str = "synthetic-bambu-key-003";
const WRONG_KEY: &str = "synthetic-wrong-key-004";
const GCODE: &str = "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\nG1 X0\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";
const PRINTERS: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example MK9'\nexternal_job='Part'\n[[printers]]\nid='twin'\nname='Twin'\nmodel='Example MK9'\n[[printers]]\nid='bambu'\nname='Bambu'\nmodel='Example MK9'\nkind='bambu'\n";
const VERSION: &str = "/slicer/api/version";
const FILES: &str = "/slicer/api/files/local";

fn config(enabled: bool) -> String {
    format!("{PRINTERS}[slicer_upload]\nenabled={enabled}\n[slicer_upload.keys]\ndemo='{DEMO_KEY}'\ntwin='{TWIN_KEY}'\nbambu='{BAMBU_KEY}'\n")
}

fn app_with(root: &Path, enabled: bool, change: impl FnOnce(&mut ServerConfig)) -> Router {
    let config = Config::from_text(&config(enabled), None).unwrap();
    let mut settings = ServerConfig {
        slicer_upload: Keys::new(&config),
        ..Default::default()
    };
    settings.storage.data_dir = root.to_path_buf();
    settings.storage.min_free = 0;
    settings.storage.max_upload = 1 << 20;
    change(&mut settings);
    let clock = Arc::new(dutchman_print::simulated::SystemClock::default());
    let backend = dutchman_print::simulated::Simulated::new(config, clock).unwrap();
    dutchman_print::router(Arc::new(backend), settings)
}
fn app(root: &Path) -> Router {
    app_with(root, true, |_| ())
}

fn part(name: &str, value: &str) -> Vec<u8> {
    format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        .into_bytes()
}
fn file(name: &str, bytes: &[u8]) -> Vec<u8> {
    let head = format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n");
    [head.as_bytes(), bytes, b"\r\n"].concat()
}
/// The form as slicers are expected to send it: the wish to print and a folder, then the file.
fn form(name: &str, bytes: &[u8]) -> Vec<u8> {
    let fields = [part("print", "false"), part("path", "")].concat();
    [fields, file(name, bytes), b"--b--\r\n".to_vec()].concat()
}
fn upload(key: &str, body: impl Into<Body>) -> Request<Body> {
    Request::post(FILES)
        .header("x-api-key", key)
        .header("content-type", "multipart/form-data; boundary=b")
        .body(body.into())
        .unwrap()
}
fn call(method: &str, path: &str, key: Option<&str>) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    request.body(Body::empty()).unwrap()
}
async fn reply(app: &Router, request: Request<Body>, status: u16) -> Value {
    let response = app.clone().oneshot(request).await.unwrap();
    let actual = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(actual, status, "{text}");
    for key in [DEMO_KEY, TWIN_KEY, BAMBU_KEY, WRONG_KEY] {
        assert!(!text.contains(key), "{text}");
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}
fn error(reply: &Value) -> &str {
    assert_eq!(reply.as_object().unwrap().len(), 1, "{reply}");
    reply["error"].as_str().unwrap()
}
fn job_folders(root: &Path) -> usize {
    std::fs::read_dir(root)
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
        .count()
}
fn archive(extra: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in [("3D/demo.model", "<model/>")].iter().chain(extra) {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn the_test_button_gets_a_version_with_each_key() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    for key in [DEMO_KEY, TWIN_KEY] {
        let version = reply(&app, call("GET", VERSION, Some(key)), 200).await;
        assert_eq!(version["api"], "0.1");
        assert_eq!(version["server"], env!("CARGO_PKG_VERSION"));
        let text = version["text"].as_str().unwrap();
        assert!(text.starts_with("OctoPrint ") && text.contains("Dutchman Print"));
    }
}

#[tokio::test]
async fn each_key_stores_a_job_for_its_own_printer_and_starts_nothing() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    for (key, printer) in [(DEMO_KEY, "demo"), (TWIN_KEY, "twin")] {
        // Neither a printer nor a name in the form changes what the key and the file say.
        let body = [
            part("printer", "bambu"),
            part("name", "Other"),
            form("part.gcode", GCODE.as_bytes()),
        ]
        .concat();
        let response = app.clone().oneshot(upload(key, body)).await.unwrap();
        assert_eq!(response.status(), 201);
        let location = response.headers()["location"].to_str().unwrap().to_owned();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            answer,
            json!({
                "files": {"local": {"name": "part.gcode", "path": "part.gcode", "origin": "local", "refs": {"resource": location}}},
                "done": true, "effectiveSelect": false, "effectivePrint": false,
            })
        );
        let job = reply(&app, call("GET", &location, None), 200).await;
        assert_eq!(job["printer"], printer);
        assert_eq!(job["name"], "part.gcode");
        assert_eq!(job["state"], "ready");
        assert_eq!(job["estimate"]["sliced"], true);
        let stored = root
            .path()
            .join(job["id"].as_str().unwrap())
            .join("input.gcode");
        assert_eq!(std::fs::read(stored).unwrap(), GCODE.as_bytes());
    }
    let printers = reply(&app, call("GET", "/api/v1/printers", None), 200).await;
    assert_eq!(printers[1]["state"], "idle");
    let queue = reply(&app, call("GET", "/api/v1/queue", None), 200).await;
    assert_eq!(queue, json!([]));
}

/// A POST as a person confirms it.
async fn confirmed(app: &Router, path: &str, body: Value, status: u16) -> Value {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .header(
            "plugin-confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(Body::from(body.to_string()))
        .unwrap();
    reply(app, request, status).await
}

#[tokio::test]
async fn an_upload_is_found_in_the_list_and_started_through_the_queue() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let body = form("part.gcode", GCODE.as_bytes());
    reply(&app, upload(TWIN_KEY, body), 201).await;

    let listing = reply(&app, call("GET", "/api/v1/jobs", None), 200).await;
    let jobs = listing["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{listing}");
    assert_eq!(jobs[0]["name"], "part.gcode");
    assert_eq!(jobs[0]["printer"], "twin");
    assert_eq!(jobs[0]["queued"], false);
    let job = jobs[0]["id"].as_str().unwrap();

    let add = json!({"job":job,"target":"twin"});
    let entry = confirmed(&app, "/api/v1/queue", add, 201).await;
    let clear = json!({"action":"clear","printer":"twin"});
    let challenge = confirmed(&app, "/api/v1/confirmations", clear, 201).await;
    let answer = json!({"confirmation":challenge["id"]});
    confirmed(&app, "/api/v1/printers/twin/clear", answer, 204).await;
    let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
    let ask = json!({"printer":"twin"});
    let challenge = confirmed(&app, &format!("{path}/confirmations"), ask, 201).await;
    let answer = json!({"confirmation":challenge["id"]});
    let started = confirmed(&app, &format!("{path}/dispatch"), answer, 200).await;
    assert_eq!(started["state"], "printing");
    assert_eq!(started["name"], "part.gcode");
    let listing = reply(&app, call("GET", "/api/v1/jobs", None), 200).await;
    assert_eq!(listing["jobs"], json!([]));
}

#[tokio::test]
async fn names_are_cleaned_like_those_of_any_other_upload() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let long = format!("{}.gcode", "a".repeat(300));
    for name in ["../../lid.gcode", "Lid 0.2mm PLA.gcode", &long] {
        let answer = reply(&app, upload(TWIN_KEY, form(name, GCODE.as_bytes())), 201).await;
        let body = [
            part("printer", "twin"),
            file(name, GCODE.as_bytes()),
            b"--b--\r\n".to_vec(),
        ];
        let usual = Request::post("/api/v1/jobs")
            .header("content-type", "multipart/form-data; boundary=b")
            .body(Body::from(body.concat()))
            .unwrap();
        let usual = reply(&app, usual, 201).await;
        assert_eq!(answer["files"]["local"]["name"], usual["name"]);
    }
}

#[tokio::test]
async fn a_wrong_or_missing_key_is_refused_before_anything_is_stored() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let mut twice = call("GET", VERSION, Some(DEMO_KEY));
    twice
        .headers_mut()
        .append("x-api-key", TWIN_KEY.parse().unwrap());
    let mut requests = vec![twice, call("POST", FILES, None)];
    for key in ["", WRONG_KEY, &DEMO_KEY[1..], &format!("{DEMO_KEY}x")] {
        requests.push(call("GET", VERSION, Some(key)));
        requests.push(upload(key, form("part.gcode", GCODE.as_bytes())));
    }
    requests.push(call("GET", VERSION, None));
    for request in requests {
        let refused = reply(&app, request, 403).await;
        assert!(error(&refused).contains("missing or wrong"), "{refused}");
    }
    assert_eq!(job_folders(root.path()), 0);
}

#[tokio::test]
async fn every_other_slicer_route_is_not_found() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    for (method, path) in [
        ("GET", "/slicer"),
        ("GET", "/slicer/"),
        ("GET", "/slicer/api/printer"),
        ("GET", "/slicer/api/version/"),
        ("GET", "/slicer/api/%76ersion"),
        ("POST", VERSION),
        ("HEAD", VERSION),
        ("GET", FILES),
        ("DELETE", FILES),
        ("POST", "/slicer/api/job"),
        ("POST", "/slicer/api/files/sdcard"),
        ("POST", "/slicer/api/v1/confirmations"),
        ("GET", "/slicer/../api/v1/printers"),
    ] {
        for key in [None, Some(DEMO_KEY)] {
            let response = app.clone().oneshot(call(method, path, key)).await.unwrap();
            assert_eq!(response.status(), 404, "{method} {path}");
        }
    }
    let outside = app
        .clone()
        .oneshot(call("GET", "/slicers/api/version", Some(DEMO_KEY)));
    assert_eq!(outside.await.unwrap().status(), 404);
}

fn signed_in(mut request: Request<Body>) -> Request<Body> {
    use base64::Engine as _;
    let login = base64::engine::general_purpose::STANDARD.encode("dutchman:synthetic-password");
    let headers = request.headers_mut();
    headers.insert("authorization", format!("Basic {login}").parse().unwrap());
    request
}

#[tokio::test]
async fn it_is_off_unless_enabled() {
    let root = tempfile::tempdir().unwrap();
    let off = app_with(root.path(), false, |_| ());
    let requests = || {
        [
            call("GET", VERSION, Some(DEMO_KEY)),
            call("GET", "/slicer/api/printer", None),
            upload(DEMO_KEY, form("part.gcode", GCODE.as_bytes())),
        ]
    };
    for request in requests() {
        let refused = reply(&off, request, 404).await;
        assert!(error(&refused).contains("turned off"), "{refused}");
    }
    // With a password, even that is only told after signing in.
    let locked = app_with(root.path(), false, |settings| {
        settings.login = Some(("dutchman".into(), "synthetic-password".into()));
    });
    for request in requests() {
        reply(&locked, request, 401).await;
    }
    for request in requests() {
        reply(&locked, signed_in(request), 404).await;
    }
    assert_eq!(job_folders(root.path()), 0);
}

#[tokio::test]
async fn a_key_replaces_the_password_on_its_two_routes_only() {
    let root = tempfile::tempdir().unwrap();
    let app = app_with(root.path(), true, |settings| {
        settings.login = Some(("dutchman".into(), "synthetic-password".into()));
    });
    reply(&app, call("GET", VERSION, Some(TWIN_KEY)), 200).await;
    let body = form("part.gcode", GCODE.as_bytes());
    let answer = reply(&app, upload(TWIN_KEY, body.clone()), 201).await;
    // The password does not replace the key.
    reply(&app, signed_in(call("GET", VERSION, None)), 403).await;
    reply(&app, signed_in(upload(WRONG_KEY, body)), 403).await;
    let job = answer["files"]["local"]["refs"]["resource"]
        .as_str()
        .unwrap();
    for (method, path) in [
        ("GET", job),
        ("GET", "/api/v1/printers"),
        ("POST", "/api/v1/jobs?printer=twin"),
        ("POST", "/api/v1/confirmations"),
        ("POST", "/api/v1/printers/twin/clear"),
        ("GET", "/unknown"),
    ] {
        reply(&app, call(method, path, Some(TWIN_KEY)), 401).await;
    }
    reply(&app, signed_in(call("GET", job, None)), 200).await;
}

#[tokio::test]
async fn a_browser_page_from_elsewhere_cannot_upload() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let mut request = upload(DEMO_KEY, form("part.gcode", GCODE.as_bytes()));
    let origin = "https://elsewhere.example".parse().unwrap();
    request.headers_mut().insert("origin", origin);
    reply(&app, request, 403).await;
    assert_eq!(job_folders(root.path()), 0);
}

#[tokio::test]
async fn a_wish_to_start_is_refused_wherever_it_is_in_the_form() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let end = b"--b--\r\n".to_vec();
    let sliced = file("part.gcode", GCODE.as_bytes());
    for field in ["print", "select"] {
        let wish = part(field, "true");
        for body in [
            [wish.clone(), sliced.clone(), end.clone()].concat(),
            [sliced.clone(), wish.clone(), end.clone()].concat(),
            [wish, part(field, "false"), sliced.clone(), end.clone()].concat(),
        ] {
            let refused = reply(&app, upload(TWIN_KEY, body), 409).await;
            let message = error(&refused);
            assert!(
                message.contains("never starts a print from a slicer"),
                "{message}"
            );
            assert!(message.contains("not kept"), "{message}");
        }
    }
    assert_eq!(job_folders(root.path()), 0);
    let printers = reply(&app, call("GET", "/api/v1/printers", None), 200).await;
    assert_eq!(printers[1]["state"], "idle");
}

#[tokio::test]
async fn only_sliced_files_are_taken_and_refusals_say_what_to_do() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let project = archive(&[]);
    let sliced = archive(&[("Metadata/plate_1.gcode", GCODE)]);
    let two_plates = archive(&[
        ("Metadata/plate_1.gcode", GCODE),
        ("Metadata/plate_2.gcode", GCODE),
    ]);
    let stl = b"solid part\nendsolid part\n";
    let gcode = GCODE.as_bytes();
    for (key, name, bytes, status, part) in [
        (
            TWIN_KEY,
            "part.3mf",
            project.as_slice(),
            400,
            "takes text G-code from a slicer",
        ),
        (
            TWIN_KEY,
            "part.gcode.3mf",
            &sliced,
            400,
            "takes text G-code from a slicer",
        ),
        (TWIN_KEY, "part.stl", stl, 400, "An STL is not sliced."),
        (
            TWIN_KEY,
            "part.bgcode",
            b"GCDE\x01",
            400,
            "Print could not check this binary G-code",
        ),
        (
            TWIN_KEY,
            "part.gcode",
            b"GCDE\x01",
            400,
            "For a PrusaLink printer, name the file .bgcode",
        ),
        (
            TWIN_KEY,
            "part.gcode",
            b"Shopping list\n",
            400,
            "The file has no G-code commands.",
        ),
        (BAMBU_KEY, "part.3mf", &project, 400, "not sliced yet"),
        (
            BAMBU_KEY,
            "part.gcode.3mf",
            &two_plates,
            400,
            "Export one sliced plate",
        ),
        (
            BAMBU_KEY,
            "part.gcode",
            gcode,
            409,
            "Bambu printers need a sliced 3MF",
        ),
    ] {
        let refused = reply(&app, upload(key, form(name, bytes)), status).await;
        assert!(error(&refused).contains(part), "{name}: {refused}");
    }
    let raw = Request::post(format!("{FILES}?printer=twin"))
        .header("x-api-key", DEMO_KEY)
        .header("content-type", "text/x.gcode")
        .body(Body::from(GCODE))
        .unwrap();
    let refused = reply(&app, raw, 415).await;
    assert!(error(&refused).contains("multipart/form-data"), "{refused}");
    reply(&app, upload(TWIN_KEY, b"--b--\r\n".to_vec()), 400).await;
    assert_eq!(job_folders(root.path()), 0);

    let answer = reply(
        &app,
        upload(BAMBU_KEY, form("part.gcode.3mf", &sliced)),
        201,
    )
    .await;
    let job = answer["files"]["local"]["refs"]["resource"]
        .as_str()
        .unwrap();
    let job = reply(&app, call("GET", job, None), 200).await;
    assert_eq!(job["printer"], "bambu");
    assert_eq!(job["estimate"]["sliced"], true);
}

#[tokio::test]
async fn binary_gcode_is_taken_only_for_a_printer_that_can_print_it() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let bytes = bgcode::file("T0\nG1 X0\n");

    let refused = reply(&app, upload(BAMBU_KEY, form("part.bgcode", &bytes)), 409).await;
    assert!(
        error(&refused).starts_with("This is not text G-code."),
        "{refused}"
    );
    assert_eq!(job_folders(root.path()), 0);

    let answer = reply(&app, upload(DEMO_KEY, form("part.bgcode", &bytes)), 201).await;
    let job = answer["files"]["local"]["refs"]["resource"]
        .as_str()
        .unwrap();
    let job = reply(&app, call("GET", job, None), 200).await;
    assert_eq!(job["printer"], "demo");
    assert_eq!(job["estimate"]["sliced"], true);
    assert_eq!(job["state"], "ready");
}

#[tokio::test]
async fn an_oversized_or_broken_upload_leaves_nothing_behind() {
    let root = tempfile::tempdir().unwrap();
    let app = app_with(root.path(), true, |settings| {
        settings.storage.max_upload = 1024;
    });
    for size in [1025, 3 << 20] {
        // In pieces, as from a network.
        let body = form("part.gcode", &vec![b'G'; size]);
        let pieces: Vec<_> = body
            .chunks(512)
            .map(|piece| Ok::<_, std::io::Error>(piece.to_vec()))
            .collect();
        let body = Body::from_stream(futures_util::stream::iter(pieces));
        let refused = reply(&app, upload(TWIN_KEY, body), 413).await;
        assert_eq!(
            error(&refused),
            "The upload is too big. Choose a smaller file."
        );
        assert_eq!(job_folders(root.path()), 0);
    }
    // The body ends inside the file, and the connection breaks inside the file.
    let body = form("part.gcode", GCODE.as_bytes());
    let cut = body[..body.len() - 60].to_vec();
    let broken = futures_util::stream::iter([
        Ok(cut.clone()),
        Err(std::io::Error::other("synthetic break")),
    ]);
    for body in [Body::from(cut), Body::from_stream(broken)] {
        let refused = reply(&app, upload(TWIN_KEY, body), 400).await;
        // Where the reader notices the break depends on how much arrived at once.
        assert!(error(&refused).starts_with("Cannot read the "), "{refused}");
        assert_eq!(job_folders(root.path()), 0);
    }
    reply(&app, upload(TWIN_KEY, body), 201).await;
}

async fn confirmed_stop(app: &Router, printer: &str) -> Value {
    let post = |path: String, body: Value| {
        Request::post(path)
            .header("content-type", "application/json")
            .header(
                "Plugin-Confirmation",
                dutchman_print::new_job_id().unwrap().repeat(2),
            )
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let ask = json!({"action": "stop", "printer": printer});
    let asked = reply(app, post("/api/v1/confirmations".into(), ask), 201).await;
    let path = format!("/api/v1/printers/{printer}/stop");
    let confirmed = json!({"confirmation": asked["id"]});
    reply(app, post(path, confirmed), 200).await
}

#[tokio::test]
async fn stop_goes_out_while_a_slow_upload_for_the_same_printer_is_unfinished() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path());
    let body = form("part.gcode", GCODE.as_bytes());
    let (first, last) = body.split_at(body.len() - 60);
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async {
        let chunk = receiver.recv().await?;
        Some((Ok::<_, std::io::Error>(chunk), receiver))
    });
    sender.send(first.to_vec()).unwrap();
    let slow = tokio::spawn({
        let app = app.clone();
        let request = upload(DEMO_KEY, Body::from_stream(stream));
        async move { reply(&app, request, 201).await }
    });
    let limit = Duration::from_secs(30);
    tokio::time::timeout(limit, async {
        while job_folders(root.path()) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let stopped = tokio::time::timeout(limit, confirmed_stop(&app, "demo"))
        .await
        .unwrap();
    assert_ne!(stopped["state"], "printing");
    assert!(!slow.is_finished());
    sender.send(last.to_vec()).unwrap();
    drop(sender);
    tokio::time::timeout(limit, slow).await.unwrap().unwrap();
}

struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_config(root: &Path, text: &str) -> std::path::PathBuf {
    let path = root.join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}
fn program(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .arg("--config")
        .arg(root.join("config.toml"))
        .arg("--data-dir")
        .arg(root.join("data"))
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
        .stdin(Stdio::null());
    command
}

/// Sends everything before it reads the reply, as a slicer does.
fn exchange(address: &str, key: &str, method: &str, path: &str, body: &[u8]) -> String {
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let length = body.len();
    let head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Api-Key: {key}\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn the_real_service_answers_refusals_after_the_whole_file_and_never_shows_a_key() {
    let root = tempfile::tempdir().unwrap();
    private_config(root.path(), &config(true));
    let (window, log) = (
        root.path().join("window.txt"),
        root.path().join("print.log"),
    );
    let child = program(root.path())
        .args(["serve", "--listen", "127.0.0.1:0", "--log-file"])
        .arg(&log)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&window).unwrap())
        .spawn()
        .unwrap();
    let running = Running(child);
    let began = Instant::now();
    let address = loop {
        let seen = std::fs::read_to_string(&window).unwrap();
        if let Some((_, rest)) = seen.split_once("listening on http://") {
            if let Some((address, _)) = rest.split_once('\n') {
                break address.to_owned();
            }
        }
        assert!(began.elapsed() < Duration::from_secs(60), "{seen}");
        std::thread::sleep(Duration::from_millis(10));
    };
    let send = |key, method, path, body: &[u8]| exchange(&address, key, method, path, body);
    let mut seen = send(DEMO_KEY, "GET", VERSION, b"");
    assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
    let wrong = send(WRONG_KEY, "GET", VERSION, b"");
    assert!(wrong.starts_with("HTTP/1.1 403"), "{wrong}");
    let good = send(
        TWIN_KEY,
        "POST",
        FILES,
        &form("part.gcode", GCODE.as_bytes()),
    );
    assert!(good.starts_with("HTTP/1.1 201"), "{good}");
    // Zeros are not binary G-code, and the answer comes after the whole file.
    let large = send(
        TWIN_KEY,
        "POST",
        FILES,
        &form("part.bgcode", &vec![0; 8 << 20]),
    );
    assert!(large.starts_with("HTTP/1.1 400"), "{large}");
    assert!(
        large.contains("does not start as binary G-code does"),
        "{large}"
    );
    drop(running);
    for text in [wrong, good, large] {
        seen.push_str(&text);
    }
    seen.push_str(&std::fs::read_to_string(&window).unwrap());
    seen.push_str(&std::fs::read_to_string(&log).unwrap());
    for args in [
        &["config-check", "--json"][..],
        &["config-check"],
        &["printers", "--json"],
    ] {
        let output = program(root.path()).args(args).output().unwrap();
        assert!(output.status.success());
        seen.push_str(&String::from_utf8_lossy(&output.stdout));
        seen.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    // A mistake in the table is explained without the key.
    let shared = config(true).replace(TWIN_KEY, DEMO_KEY);
    private_config(root.path(), &shared);
    let output = program(root.path()).args(["printers"]).output().unwrap();
    assert!(!output.status.success());
    let refused = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(refused.contains("same slicer upload key"), "{refused}");
    seen.push_str(&refused);
    for key in [DEMO_KEY, TWIN_KEY, BAMBU_KEY, WRONG_KEY] {
        assert!(!seen.contains(key), "{seen}");
    }
}
