//! Synthetic 3MF files and simulated printers; no printer connections.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "helpers/concurrent.rs"]
mod concurrent;

use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use dutchman_print::backend::{Backend, Error, JobState, Options, PrinterState};
use dutchman_print::config::Config;
use dutchman_print::simulated::{Clock, Simulated};
use dutchman_print::{router, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt as _;

const CONFIG: &str = "[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"demo\"\nname = \"Demo printer\"\nmodel = \"Example model\"\n";
const SECRET: &str = "private-test-value";
const BOUNDARY: &str = "print-tests-boundary";

#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
impl TestClock {
    fn advance(&self, seconds: u64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

fn private_config(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}
fn simulation(clock: Arc<TestClock>) -> Arc<Simulated> {
    Arc::new(Simulated::new(toml::from_str(CONFIG).unwrap(), clock).unwrap())
}
fn settings(dir: &Path, clock: Arc<TestClock>) -> ServerConfig {
    let mut settings = ServerConfig {
        clock,
        ..Default::default()
    };
    settings.storage.data_dir = dir.to_path_buf();
    settings.storage.min_free = 0;
    settings
}
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        out.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}
fn model() -> Vec<u8> {
    zip(&[
        ("3D/demo.model", b"<model/>"),
        ("[Content_Types].xml", b"<Types/>"),
    ])
}
fn form(files: &[(&str, &[u8])], fields: &[(&str, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (key, value) in fields {
        write!(
            body,
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n"
        )
        .unwrap();
    }
    for (name, bytes) in files {
        write!(body, "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n").unwrap();
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    write!(body, "--{BOUNDARY}--\r\n").unwrap();
    body
}
fn upload(files: &[(&str, &[u8])], fields: &[(&str, &str)]) -> Request<Body> {
    Request::post("/api/v1/jobs")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(form(files, fields)))
        .unwrap()
}
fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}
fn action(path: &str, token: Option<&str>) -> Request<Body> {
    let mut request = Request::post(path);
    if let Some(token) = token {
        request = request.header("Plugin-Confirmation", token);
    }
    request.body(Body::empty()).unwrap()
}
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    (
        status,
        headers,
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
}
async fn accepted(app: &Router, request: Request<Body>, expected: u16) -> Value {
    let (status, _, body) = send(app, request).await;
    assert_eq!(
        status.as_u16(),
        expected,
        "{}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap()
}
async fn challenge(app: &Router, action: &str, job: Option<&str>) -> Value {
    accepted(
        app,
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":action,"printer":"demo","job":job}).to_string(),
            ))
            .unwrap(),
        201,
    )
    .await
}
async fn confirmed(app: &Router, path: &str, token: &str) -> Request<Body> {
    let parts: Vec<_> = path.split('/').collect();
    let act = parts.last().copied().unwrap();
    let job = if parts.get(3) == Some(&"jobs") {
        parts.get(4).copied()
    } else {
        None
    };
    let c = challenge(app, act, job).await;
    action(
        &format!("{path}?confirmation={}", c["id"].as_str().unwrap()),
        Some(token),
    )
}
/// A read never expires jobs; the next change request does. Send one that changes nothing.
async fn expire_on_mutation(app: &Router) {
    let request = Request::delete("/api/v1/queue/nothing-here")
        .body(Body::empty())
        .unwrap();
    let status = send(app, request).await.0;
    assert!(status.is_client_error(), "{status}");
}
async fn ready(app: &Router) -> Value {
    let request = confirmed(
        app,
        "/api/v1/printers/demo/clear",
        &dutchman_print::new_job_id().unwrap().repeat(2),
    )
    .await;
    assert_eq!(send(app, request).await.0, StatusCode::NO_CONTENT);
    accepted(
        app,
        upload(
            &[("bracket.3mf", &model())],
            &[
                ("printer", "demo"),
                ("name", "Bracket"),
                ("printer_profile", "Demo"),
                ("print_profile", "Fine"),
                ("filament_profile", "PLA"),
            ],
        ),
        201,
    )
    .await
}

#[tokio::test]
async fn simulator_printer_stop_ends_only_the_confirmed_live_job() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    // Stop needs a live job to confirm against.
    let (status, _, _) = send(
        &app,
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":"stop","printer":"demo"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let start = format!("/api/v1/jobs/{id}/start");
    accepted(&app, confirmed(&app, &start, &token()).await, 200).await;
    clock.advance(5);
    let stopped = accepted(
        &app,
        confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
        200,
    )
    .await;
    assert_eq!(stopped["state"], "idle");
    assert!(stopped.get("job_id").is_none_or(Value::is_null));
    // The Stop reply itself says the bed must be checked before the next start.
    assert_eq!(stopped["needs_clearing"], true);
    let job = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(job["state"], "cancelled");
    let printers = accepted(&app, get("/api/v1/printers"), 200).await;
    assert_eq!(printers[0]["needs_clearing"], true);
}

#[tokio::test]
async fn simulator_lifecycle_uses_clock_without_sleeping() {
    let clock = Arc::new(TestClock::default());
    let backend = simulation(clock.clone());
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let estimate = backend
        .prepare("one", &input, "demo", Options::default())
        .await
        .unwrap();
    assert_eq!(
        estimate.seconds,
        Some(60 + std::fs::metadata(&input).unwrap().len() / 1024)
    );
    assert_eq!(backend.job("one").await.unwrap().state, JobState::Ready);
    let again = backend
        .prepare("two", &input, "demo", Options::default())
        .await
        .unwrap();
    assert_eq!(again.filament_mm, estimate.filament_mm);
    assert_eq!(again.layers, estimate.layers);
    backend.start("one").await.unwrap();
    assert!(matches!(backend.start("two").await, Err(Error::Busy)));
    clock.advance(20);
    let job = backend.job("one").await.unwrap();
    assert!(job.progress.unwrap() > 0.0 && job.progress.unwrap() < 1.0);
    let printers = backend.printers().await.unwrap();
    assert_eq!(printers[0].state, PrinterState::Printing);
    assert_eq!(printers[0].job_id.as_deref(), Some("one"));
    assert_eq!(printers[0].nozzle_temperature, Some(210.0));
    let paused = backend.pause("demo").await.unwrap();
    clock.advance(1000);
    assert_eq!(backend.job("one").await.unwrap().progress, paused.progress);
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        PrinterState::Paused
    );
    backend.resume("demo").await.unwrap();
    clock.advance(1000);
    assert_eq!(backend.job("one").await.unwrap().state, JobState::Done);
    assert_eq!(backend.job("one").await.unwrap().progress, Some(1.0));
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        PrinterState::Idle
    );
    backend.start("two").await.unwrap();
    backend.cancel("two").await.unwrap();
    clock.advance(1000);
    assert_eq!(backend.job("two").await.unwrap().state, JobState::Cancelled);
    assert!(matches!(backend.start("two").await, Err(Error::Refused(_))));
    assert!(matches!(backend.job("missing").await, Err(Error::NotFound)));
    assert!(matches!(
        backend
            .prepare("no", &input, "missing", Options::default())
            .await,
        Err(Error::NotFound)
    ));
    backend.forget("one").await.unwrap();
    assert!(matches!(backend.job("one").await, Err(Error::NotFound)));
}

#[tokio::test]
async fn api_lifecycle_and_all_machine_routes_require_fresh_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    assert_eq!(job["state"], "ready");
    assert_eq!(job["name"], "Bracket");
    assert_eq!(job["printer"], "demo");
    assert!(dir.path().join(id).join("input.3mf").is_file());
    assert!(!dir.path().join(id).join("check").exists());
    assert!(job["estimate"].get("preview").is_none());
    let paths = [
        format!("/api/v1/jobs/{id}/start"),
        format!("/api/v1/jobs/{id}/cancel"),
        "/api/v1/printers/demo/pause".into(),
        "/api/v1/printers/demo/resume".into(),
        "/api/v1/printers/demo/clear".into(),
    ];
    for path in &paths {
        for token in [
            None,
            Some("bad"),
            Some("A".repeat(64)).as_deref(),
            Some("g".repeat(64)).as_deref(),
            Some("a".repeat(63)).as_deref(),
            Some("a".repeat(65)).as_deref(),
        ] {
            let (status, _, body) = send(&app, action(path, token)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(String::from_utf8_lossy(&body).contains("confirmation in SolidCraft"));
        }
    }
    let token = "a".repeat(64);
    let started = accepted(&app, confirmed(&app, &paths[0], &token).await, 200).await;
    assert_eq!(started["state"], "printing");
    clock.advance(10);
    let progress = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert!(progress["progress"].as_f64().unwrap() > 0.0);
    let printers = accepted(&app, get("/api/v1/printers"), 200).await;
    assert_eq!(printers[0]["job_name"], "Bracket");
    assert_eq!(
        printers[0]["controls"],
        json!(["start", "pause", "resume", "cancel", "stop", "clear"])
    );
    for path in &paths {
        assert_eq!(
            send(&app, action(path, Some(&token))).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let paused = accepted(&app, confirmed(&app, &paths[2], &"b".repeat(64)).await, 200).await;
    assert_eq!(paused["state"], "paused");
    clock.advance(20);
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await["progress"],
        paused["progress"]
    );
    assert_eq!(
        accepted(&app, confirmed(&app, &paths[3], &"c".repeat(64)).await, 200).await["state"],
        "printing"
    );
    assert_eq!(
        accepted(&app, confirmed(&app, &paths[1], &"d".repeat(64)).await, 200).await["state"],
        "cancelled"
    );
    assert_eq!(
        send(&app, get(&format!("/api/v1/jobs/{id}/preview.png")))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    // A confirmation is remembered for ten minutes, then may be accepted again.
    clock.advance(600);
    let next = ready(&app).await;
    let next_id = next["id"].as_str().unwrap();
    assert_eq!(
        accepted(
            &app,
            confirmed(&app, &format!("/api/v1/jobs/{next_id}/start"), &token).await,
            200
        )
        .await["state"],
        "printing"
    );
    clock.advance(100);
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{next_id}")), 200).await["state"],
        "done"
    );
    clock.advance(3601);
    expire_on_mutation(&app).await;
    assert_eq!(
        send(&app, get(&format!("/api/v1/jobs/{id}"))).await.0,
        StatusCode::NOT_FOUND
    );
    assert!(!dir.path().join(id).exists());
}

#[tokio::test]
async fn authentication_origin_and_security_headers_cover_routes() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut config = settings(dir.path(), clock.clone());
    config.login = Some(("user".into(), SECRET.into()));
    config.public_origin = vec!["https://cad.example.org".into()];
    let app = router(simulation(clock), config);
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("user:{SECRET}"))
    );
    for (method, path, auth, origin, site, expected) in [
        ("GET", "/healthz", "", "", "", 200),
        ("GET", "/api/v1/printers", "", "", "", 401),
        ("GET", "/api/v1/jobs/missing", "Basic broken", "", "", 401),
        ("GET", "/api/v1/jobs/missing/preview.png", "", "", "", 401),
        ("POST", "/api/v1/jobs", "", "", "", 401),
        ("GET", "/api/v1/printers", basic.as_str(), "", "", 200),
        ("GET", "/api/v1/printers/demo/check", "", "", "", 401),
        ("GET", "/api/v1/printers/missing/check", "", "", "", 401),
        (
            "GET",
            "/api/v1/printers/demo/check",
            "Basic broken",
            "",
            "",
            401,
        ),
        (
            "GET",
            "/api/v1/printers/demo/check",
            basic.as_str(),
            "",
            "",
            200,
        ),
        (
            "POST",
            "/api/v1/jobs/missing/start",
            basic.as_str(),
            "",
            "cross-site",
            403,
        ),
        (
            "POST",
            "/api/v1/jobs/missing/cancel",
            basic.as_str(),
            "null",
            "",
            403,
        ),
        (
            "POST",
            "/api/v1/printers/demo/pause",
            basic.as_str(),
            "http://evil.example",
            "",
            403,
        ),
        (
            "POST",
            "/api/v1/printers/demo/resume",
            basic.as_str(),
            "https://cad.example.org/path",
            "",
            403,
        ),
        (
            "POST",
            "/api/v1/printers",
            basic.as_str(),
            "https://cad.example.org",
            "",
            405,
        ),
        (
            "POST",
            "/api/v1/printers",
            basic.as_str(),
            "http://127.0.0.1:8730",
            "",
            405,
        ),
        (
            "POST",
            "/api/v1/printers",
            basic.as_str(),
            "http://127.0.0.1:8731",
            "",
            403,
        ),
    ] {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:8730");
        if !auth.is_empty() {
            request = request.header(header::AUTHORIZATION, auth);
        }
        if !origin.is_empty() {
            request = request.header(header::ORIGIN, origin);
        }
        if !site.is_empty() {
            request = request.header("sec-fetch-site", site);
        }
        let (status, headers, body) = send(&app, request.body(Body::empty()).unwrap()).await;
        assert_eq!(status.as_u16(), expected, "{method} {path} {origin}");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(headers.contains_key(header::CONTENT_SECURITY_POLICY));
        assert!(!String::from_utf8_lossy(&body).contains(SECRET));
        if expected >= 400 {
            assert_eq!(headers[header::CONTENT_TYPE], "application/json");
            let error: Value = serde_json::from_slice(&body).unwrap();
            assert!(error["error"].as_str().is_some_and(|text| !text.is_empty()));
        }
    }
    let mut request = upload(&[("part.3mf", &model())], &[("printer", "demo")]);
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, basic.parse().unwrap());
    let job = accepted(&app, request, 201).await;
    let path = format!("/api/v1/jobs/{}/start", job["id"].as_str().unwrap());
    let auth_challenge = |act: &str, job: Option<&str>| {
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .header(header::AUTHORIZATION, basic.as_str())
            .body(Body::from(
                json!({"action":act,"printer":"demo","job":job}).to_string(),
            ))
            .unwrap()
    };
    let c = accepted(&app, auth_challenge("clear", None), 201).await;
    let mut clear = action(
        &format!(
            "/api/v1/printers/demo/clear?confirmation={}",
            c["id"].as_str().unwrap()
        ),
        Some(&"0".repeat(64)),
    );
    clear
        .headers_mut()
        .insert(header::AUTHORIZATION, basic.parse().unwrap());
    assert_eq!(send(&app, clear).await.0, StatusCode::NO_CONTENT);
    let token = "f".repeat(64);
    assert_eq!(
        send(&app, action(&path, Some(&token))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let c = accepted(&app, auth_challenge("start", job["id"].as_str()), 201).await;
    let mut request = action(
        &format!("{path}?confirmation={}", c["id"].as_str().unwrap()),
        Some(&token),
    );
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, basic.parse().unwrap());
    assert_eq!(accepted(&app, request, 200).await["state"], "printing");
    // Refusals must not poison a later authenticated emergency Stop.
    for (auth, host, origin, expected) in [
        (
            "Basic invalid-marker",
            "127.0.0.1:8730",
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            basic.as_str(),
            "127.0.0.1:8730",
            "http://wrong-origin.invalid",
            StatusCode::FORBIDDEN,
        ),
        (
            basic.as_str(),
            "wrong-host.invalid",
            "http://127.0.0.1:8730",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let request = Request::post("/api/v1/printers/demo/stop")
            .header(header::AUTHORIZATION, auth)
            .header(header::HOST, host);
        let request = if origin.is_empty() {
            request
        } else {
            request.header(header::ORIGIN, origin)
        };
        let (status, _, body) = send(&app, request.body(Body::empty()).unwrap()).await;
        assert_eq!(status, expected);
        let body = String::from_utf8_lossy(&body);
        for private in [auth, SECRET, "wrong-origin.invalid", "wrong-host.invalid"] {
            assert!(!body.contains(private));
        }
    }
    let c = accepted(&app, auth_challenge("stop", None), 201).await;
    let mut request = action(
        &format!(
            "/api/v1/printers/demo/stop?confirmation={}",
            c["id"].as_str().unwrap()
        ),
        Some(&"a".repeat(64)),
    );
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, basic.parse().unwrap());
    assert_eq!(accepted(&app, request, 200).await["state"], "idle");
}

/// Another site can point its name at this computer: the browser then sends that name as Host, and
/// as the matching Origin of a POST.
#[tokio::test]
async fn a_site_that_points_its_name_here_reads_and_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut open = settings(dir.path(), clock.clone());
    open.public_origin = vec!["https://cad.example.org".into()];
    let app = router(simulation(clock), open);
    let asked = |method: &str, path: &str, host: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header("content-type", "application/json");
        let request = if method == "POST" {
            request.header(header::ORIGIN, format!("http://{host}"))
        } else {
            request
        };
        request.body(Body::from(body.to_string())).unwrap()
    };
    let clear = json!({"action": "clear", "printer": "demo"});
    for host in ["evil.example:8730", "127.0.0.1.evil.example"] {
        for (method, path) in [
            ("GET", "/api/v1/printers"),
            ("GET", "/api/v1/queue"),
            ("GET", "/api/v1/history"),
            ("POST", "/api/v1/confirmations"),
            ("POST", "/api/v1/printers/demo/stop"),
        ] {
            let (status, _, body) = send(&app, asked(method, path, host, clear.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} {host}");
            let error: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                error["error"],
                "Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address."
            );
        }
    }
    for host in [
        "127.0.0.1:8730",
        "[::1]:8730",
        "localhost:8730",
        "cad.example.org",
    ] {
        let read = asked("GET", "/api/v1/printers", host, Value::Null);
        assert_eq!(send(&app, read).await.0, StatusCode::OK, "{host}");
        let issue = asked("POST", "/api/v1/confirmations", host, clear.clone());
        assert_eq!(send(&app, issue).await.0, StatusCode::CREATED, "{host}");
    }
    // Tools that send no Host keep working.
    assert_eq!(send(&app, get("/api/v1/printers")).await.0, StatusCode::OK);
}

/// A page elsewhere can send to this computer's address itself. Its browser says where it is from,
/// or the body is a plain form.
#[tokio::test]
async fn a_page_elsewhere_sends_no_command_to_this_address() {
    const HOST: &str = "127.0.0.1:8730";
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut open = settings(dir.path(), clock.clone());
    open.public_origin = vec!["https://cad.example.org".into()];
    let app = router(simulation(clock), open);
    let clear = json!({"action": "clear", "printer": "demo"}).to_string();
    let asked = |path: &str, headers: &[(&str, &str)], body: &str| {
        let mut request = Request::post(path).header(header::HOST, HOST);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(Body::from(body.to_owned())).unwrap()
    };
    let json = ("content-type", "application/json");
    let paths = [
        "/api/v1/confirmations",
        "/api/v1/printers/demo/stop",
        "/api/v1/jobs",
        "/api/v1/queue",
    ];
    for from in [
        ("origin", "http://evil.example"),
        ("origin", "http://127.0.0.1:3000"),
        ("origin", "null"),
        ("referer", "http://evil.example/page"),
        ("referer", "http://127.0.0.1:3000/"),
        ("referer", "about:blank"),
        ("sec-fetch-site", "cross-site"),
    ] {
        for path in paths {
            let (status, ..) = send(&app, asked(path, &[json, from], &clear)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} {from:?}");
        }
    }
    // What a page may send without the browser asking this service first.
    for kind in [
        Some("application/x-www-form-urlencoded"),
        Some("multipart/form-data; boundary=x"),
        Some("text/plain"),
        Some("text/plain; note=application/json"),
        None,
    ] {
        let headers: Vec<_> = kind
            .map(|kind| ("content-type", kind))
            .into_iter()
            .collect();
        for path in [
            "/api/v1/confirmations",
            "/api/v1/printers/demo/stop",
            "/api/v1/queue",
        ] {
            let (status, _, body) = send(&app, asked(path, &headers, &clear)).await;
            assert_eq!(
                status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{path} {kind:?}"
            );
            let error: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                error["error"],
                "Send this request with Content-Type: application/json, or without a body."
            );
        }
    }
    // Programs name no page, and the service's own pages are welcome.
    for headers in [
        vec![json],
        vec![("content-type", "application/json; charset=utf-8")],
        vec![json, ("referer", "http://127.0.0.1:8730/farm")],
        vec![
            json,
            ("origin", "http://127.0.0.1:8730"),
            ("sec-fetch-site", "same-origin"),
        ],
        vec![json, ("referer", "https://cad.example.org/farm?x=1")],
    ] {
        let issued = send(&app, asked("/api/v1/confirmations", &headers, &clear)).await;
        assert_eq!(issued.0, StatusCode::CREATED, "{headers:?}");
    }
    // Without a body and without a type, only the confirmation is missing.
    let (status, _, body) = send(&app, asked("/api/v1/printers/demo/stop", &[], "")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&body).contains("This action needs confirmation"));
}

/// A browser sends a password only to the address it was typed for, so the name does not matter.
#[tokio::test]
async fn a_password_allows_any_name() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut locked = settings(dir.path(), clock.clone());
    // The random name of the folder is a new password for each run.
    let password = dir.path().display().to_string();
    locked.login = Some(("dutchman".into(), password.clone()));
    let app = router(simulation(clock), locked);
    let request = |auth: Option<String>| {
        let request = Request::get("/api/v1/printers").header(header::HOST, "prints.example.org");
        let request = match auth {
            Some(auth) => request.header(header::AUTHORIZATION, auth),
            None => request,
        };
        request.body(Body::empty()).unwrap()
    };
    let login = login_header("dutchman", &password);
    assert_eq!(send(&app, request(Some(login))).await.0, StatusCode::OK);
    assert_eq!(send(&app, request(None)).await.0, StatusCode::UNAUTHORIZED);
}

fn login_header(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

#[tokio::test]
async fn login_credentials_at_the_edges_never_echo_rejected_input() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut config = settings(dir.path(), clock.clone());
    config.login = Some(("user".into(), SECRET.into()));
    let app = router(simulation(clock), config);
    let valid = login_header("user", SECRET);
    let long = "synthetic-long-value".repeat(1024);
    let cases = [
        vec![String::new()],
        vec![login_header("user", "wrong-password-marker")],
        vec![login_header("wrong-user-marker", SECRET)],
        vec![login_header("user", "")],
        vec![login_header("user", &long)],
        vec![login_header(&long, SECRET)],
        vec![login_header("用戶", "密碼")],
        vec!["Bearer synthetic-token-marker".into()],
        vec!["Basic !!!invalid-marker".into()],
        vec![format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("missing-colon-marker")
        )],
        vec![format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode([0xff, b':', 0xfe])
        )],
        // Only the first header counts, so a correct one after it does not help.
        vec![login_header("user", "wrong-password-marker"), valid.clone()],
    ];
    for values in cases {
        let mut request = get("/api/v1/printers");
        for value in &values {
            request
                .headers_mut()
                .append(header::AUTHORIZATION, value.parse().unwrap());
        }
        let (status, headers, body) = send(&app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            headers[header::WWW_AUTHENTICATE],
            "Basic realm=\"Dutchman Print\", charset=\"UTF-8\""
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error":"Sign in to use Dutchman Print."})
        );
        let response = format!("{headers:?}{}", String::from_utf8_lossy(&body));
        for value in values {
            if !value.is_empty() {
                assert!(!response.contains(&value));
            }
        }
        for private in [
            SECRET,
            "wrong-password-marker",
            "wrong-user-marker",
            "用戶",
            "密碼",
            long.as_str(),
        ] {
            assert!(!response.contains(private));
        }
    }
    let mut request = get("/api/v1/printers");
    request.headers_mut().insert(
        header::AUTHORIZATION,
        valid.replacen("Basic", "basic", 1).parse().unwrap(),
    );
    assert_eq!(send(&app, request).await.0, StatusCode::OK);
}

#[tokio::test]
async fn optional_empty_and_unicode_logins_preserve_accepted_credentials() {
    for login in [None, Some(("user", "")), Some(("用戶", "密碼"))] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let mut config = settings(dir.path(), clock.clone());
        config.login = login.map(|(u, p)| (u.into(), p.into()));
        let app = router(simulation(clock), config);
        let mut request = get("/api/v1/printers");
        if let Some((user, password)) = login {
            assert_eq!(
                send(&app, get("/api/v1/printers")).await.0,
                StatusCode::UNAUTHORIZED
            );
            request.headers_mut().insert(
                header::AUTHORIZATION,
                login_header(user, password).parse().unwrap(),
            );
        }
        assert_eq!(send(&app, request).await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn remaining_routes_require_login_before_processing_requests() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut config = settings(dir.path(), clock.clone());
    config.login = Some(("user".into(), SECRET.into()));
    let app = router(simulation(clock), config);
    // Other routes and the public health exception are covered by
    // authentication_origin_and_security_headers_cover_routes.
    for (method, path) in [
        ("GET", "/api/v1/jobs/missing"),
        ("GET", "/api/v1/queue"),
        ("POST", "/api/v1/queue"),
        ("GET", "/api/v1/queue/proposals"),
        ("DELETE", "/api/v1/queue/missing"),
        ("POST", "/api/v1/queue/missing/move"),
        ("POST", "/api/v1/queue/missing/confirmations"),
        ("POST", "/api/v1/queue/missing/dispatch"),
        ("GET", "/api/v1/history"),
        ("GET", "/api/v1/history/summary"),
        ("POST", "/api/v1/confirmations"),
        ("POST", "/api/v1/jobs/missing/start"),
        ("POST", "/api/v1/jobs/missing/cancel"),
        ("POST", "/api/v1/printers/demo/stop"),
        ("POST", "/api/v1/printers/demo/pause"),
        ("POST", "/api/v1/printers/demo/resume"),
        ("POST", "/api/v1/printers/demo/clear"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = send(&app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error":"Sign in to use Dutchman Print."})
        );
    }
}

#[tokio::test]
async fn uploads_are_checked_and_failed_jobs_leave_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let valid = model();
    for request in [
        upload(&[("part.3mf", b"not a zip")], &[("printer", "demo")]),
        upload(
            &[("part.3mf", &zip(&[("readme.txt", b"hi")]))],
            &[("printer", "demo")],
        ),
        upload(
            &[("part.3mf", &zip(&[("check/3D/a.model", b"x")]))],
            &[("printer", "demo")],
        ),
        upload(
            &[("part.3mf", &zip(&[("3D/a.model", b"x"), ("../bad", b"x")]))],
            &[("printer", "demo")],
        ),
        upload(&[("part.zip", &valid)], &[("printer", "demo")]),
        upload(
            &[("one.3mf", &valid), ("two.3mf", &valid)],
            &[("printer", "demo")],
        ),
        upload(&[], &[("printer", "demo")]),
        upload(&[("part.3mf", &valid)], &[]),
        upload(
            &[("part.3mf", &valid)],
            &[("printer", "demo"), ("printer", "demo")],
        ),
    ] {
        assert_eq!(send(&app, request).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    assert_eq!(
        send(
            &app,
            upload(&[("part.3mf", &valid)], &[("printer", "missing")])
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let mut config = settings(dir.path(), clock.clone());
    config.storage.max_upload = 10;
    let small = router(simulation(clock.clone()), config);
    assert_eq!(
        send(
            &small,
            upload(&[("part.3mf", &valid)], &[("printer", "demo")])
        )
        .await
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let mut config = settings(dir.path(), clock.clone());
    config.storage.zip.entries = 1;
    assert_eq!(
        send(
            &router(simulation(clock.clone()), config),
            upload(&[("part.3mf", &valid)], &[("printer", "demo")])
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut config = settings(dir.path(), clock.clone());
    config.storage.zip.bytes = 1;
    assert_eq!(
        send(
            &router(simulation(clock.clone()), config),
            upload(&[("part.3mf", &valid)], &[("printer", "demo")])
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut config = settings(dir.path(), clock.clone());
    config.storage.max_data = 0;
    std::fs::write(dir.path().join("existing"), "x").unwrap();
    assert_eq!(
        send(
            &router(simulation(clock), config),
            upload(&[("part.3mf", &valid)], &[("printer", "demo")])
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

// Keep every write in an isolated sandbox and inspect its siblings as well as data.
fn assert_upload_sandbox(root: &Path, data: &Path, empty: bool) {
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    if empty {
        assert_eq!(std::fs::read_dir(data).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn multipart_upload_boundaries_and_errors_have_exact_responses_and_cleanup() {
    let valid = model();
    let mut over = valid.clone();
    over.push(0);
    let mut unknown = form(&[("part.3mf", &valid)], &[]);
    unknown.truncate(unknown.len() - format!("--{BOUNDARY}--\r\n").len());
    unknown.extend_from_slice(&form(&[], &[("printer", "demo"), ("unknown", "value")]));
    let unknown = Request::post("/api/v1/jobs")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(unknown))
        .unwrap();
    let cases = [
        (
            "exact limit",
            upload(&[("part.3mf", &valid)], &[("printer", "demo")]),
            201,
            None,
        ),
        (
            "one byte over",
            upload(&[("part.3mf", &over)], &[("printer", "demo")]),
            413,
            Some("The upload is too big. Choose a smaller 3MF file."),
        ),
        (
            "empty",
            upload(&[("part.3mf", b"")], &[("printer", "demo")]),
            400,
            Some("Choose a 3MF zip file."),
        ),
        (
            "missing",
            upload(&[], &[("printer", "demo")]),
            400,
            Some("Choose one .3mf file."),
        ),
        (
            "two files",
            upload(
                &[("one.3mf", &valid), ("two.3mf", &valid)],
                &[("printer", "demo")],
            ),
            400,
            Some("Choose exactly one .3mf file."),
        ),
        (
            "unknown field after file",
            unknown,
            400,
            Some("Use each documented job field once."),
        ),
    ];
    for (case, request, status, message) in cases {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let clock = Arc::new(TestClock::default());
        let mut config = settings(&data, clock.clone());
        config.storage.max_upload = valid.len() as u64;
        let app = router(simulation(clock), config);
        let reply = accepted(&app, request, status).await;
        if let Some(message) = message {
            assert_eq!(reply, json!({"error": message}), "{case}");
        } else {
            assert_eq!(reply["state"], "ready");
            let job = data.join(reply["id"].as_str().unwrap());
            assert_eq!(std::fs::read(job.join("input.3mf")).unwrap(), valid);
            // The service also marks the folder as its own.
            assert_eq!(file_names(&job), ["input.3mf", "service-job"]);
        }
        assert_upload_sandbox(root.path(), &data, status != 201);
    }
}

/// The names in a folder, sorted.
fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn multipart_hostile_filenames_stay_inside_the_data_folder() {
    for name in [
        "../escape.3mf".to_owned(),
        "dir/part.3mf".into(),
        "dir\\part.3mf".into(),
        "...".into(),
        "bad\u{0001}.3mf".into(),
        format!("{}.3mf", "a".repeat(296)),
    ] {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let clock = Arc::new(TestClock::default());
        let app = router(simulation(clock.clone()), settings(&data, clock));
        // A control character breaks the form itself; a long name keeps its ending.
        let control = name.chars().any(char::is_control);
        let long = name.chars().count() > 200;
        let sanitized = if long {
            format!("{}.3mf", "a".repeat(196))
        } else {
            dutchman_serve::upload::safe_name(&name)
        };
        let allowed = !control
            && Path::new(&sanitized)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("3mf"));
        let status = if allowed { 201 } else { 400 };
        let reply = accepted(
            &app,
            upload(&[(&name, &model())], &[("printer", "demo")]),
            status,
        )
        .await;
        if allowed {
            assert_eq!(reply["name"], sanitized);
            let job = data.join(reply["id"].as_str().unwrap());
            assert_eq!(std::fs::read(job.join("input.3mf")).unwrap(), model());
            // The service also marks the folder as its own.
            assert_eq!(file_names(&job), ["input.3mf", "service-job"]);
        } else {
            let message = if control {
                "Cannot read the multipart upload."
            } else {
                "Choose one .3mf, .stl, .gcode, or .bgcode file."
            };
            assert_eq!(reply, json!({"error":message}));
        }
        assert_upload_sandbox(root.path(), &data, !allowed);
    }
}

#[tokio::test]
async fn interrupted_uploads_cleanup_and_stop_answers_during_slow_upload() {
    for disconnect in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let clock = Arc::new(TestClock::default());
        // Stop needs a live job, so this printer is busy with one started elsewhere.
        let config = format!("{CONFIG}external_job = \"Part\"\n");
        let backend = Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap();
        let app = router(Arc::new(backend), settings(&data, clock));
        let bytes = model();
        let mut prefix = form(&[("part.3mf", &bytes)], &[("printer", "demo")]);
        let end = prefix
            .windows(bytes.len())
            .position(|part| part == bytes)
            .unwrap()
            + bytes.len() / 2;
        prefix.truncate(end);
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let (polled, observed) = tokio::sync::oneshot::channel::<()>();
        let stream = futures_util::stream::once(async move {
            Ok::<_, std::io::Error>(bytes::Bytes::from(prefix))
        });
        use futures_util::StreamExt as _;
        let stream = stream.chain(futures_util::stream::once(async move {
            let _ = polled.send(());
            let _ = wait.await;
            if disconnect {
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "Synthetic client disconnect",
                ))
            } else {
                Ok(bytes::Bytes::new())
            }
        }));
        let request = Request::post("/api/v1/jobs")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(Body::from_stream(stream))
            .unwrap();
        let uploading = tokio::spawn({
            let app = app.clone();
            async move { send(&app, request).await }
        });
        tokio::time::timeout(Duration::from_secs(30), observed)
            .await
            .unwrap()
            .unwrap();
        let stop = async {
            let request = confirmed(&app, "/api/v1/printers/demo/stop", &"f".repeat(64)).await;
            assert_eq!(accepted(&app, request, 200).await["state"], "idle");
        };
        tokio::time::timeout(Duration::from_secs(30), stop)
            .await
            .unwrap();
        release.send(()).unwrap();
        let (status, _, body) = tokio::time::timeout(Duration::from_secs(30), uploading)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error":"Cannot read the file upload."})
        );
        // Stop can persist safety state; no job directory or partial input may survive.
        for entry in std::fs::read_dir(&data).unwrap() {
            assert!(entry.unwrap().file_type().unwrap().is_file());
        }
        assert_upload_sandbox(root.path(), &data, false);
    }
}

fn cli(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(path)
        .arg("--data-dir")
        .arg(path.parent().unwrap().join("data"))
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}
#[test]
fn cli_output_confirmation_and_json_prepare_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    let listed = cli(&path, &["printers"]);
    assert!(listed.status.success());
    assert_eq!(
        listed.stdout,
        b"Demo printer: idle, Bed check needed: Check the bed, then confirm it is clear.\n"
    );
    let listed = cli(&path, &["printers", "--json"]);
    assert!(listed.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout).unwrap(),
        json!([{"id":"demo", "name":"Demo printer", "model":"Example model", "state":"idle", "needs_clearing":true, "controls":["start","pause","resume","cancel","stop","clear"]}])
    );
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let input = input.to_str().unwrap();
    let prepared = cli(
        &path,
        &[
            "print",
            input,
            "--printer",
            "demo",
            "--json",
            "--print-profile",
            "Fine",
        ],
    );
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let ready: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    assert_eq!(ready["state"], "ready");
    assert!(prepared.stderr.is_empty());
    let refused = cli(&path, &["print", input, "--printer", "demo"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Use --yes"));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Estimate:"));
    assert!(cli(&path, &["clear", "demo", "--yes"]).status.success());
    let stale = cli(
        &path,
        &["print", input, "--printer", "demo", "--json", "--yes"],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("--bed-clear --yes"));
    let started = cli(
        &path,
        &[
            "print",
            input,
            "--printer",
            "demo",
            "--json",
            "--bed-clear",
            "--yes",
        ],
    );
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let job: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(job["state"], "printing");
    let id = job["id"].as_str().unwrap();
    assert!(String::from_utf8_lossy(&started.stderr).contains("action=start"));
    for (args, state) in [
        (vec!["status", id], "printing"),
        (vec!["pause", "demo", "--yes"], "paused"),
        (vec!["resume", "demo", "--yes"], "printing"),
    ] {
        let output = cli(&path, &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["state"],
            state
        );
    }
    let refused = cli(&path, &["cancel", id]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Use --yes"));
    let cancelled = cli(&path, &["cancel", id, "--yes"]);
    assert!(cancelled.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&cancelled.stdout).unwrap()["state"],
        "cancelled"
    );
    assert!(cli(&path, &["clear", "demo", "--yes"]).status.success());
    let plain = cli(
        &path,
        &["print", input, "--printer", "demo", "--bed-clear", "--yes"],
    );
    assert!(plain.status.success());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("Estimate:"));
}

#[test]
fn config_errors_are_clear_without_echoing_file_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), &CONFIG.replace("simulated", "unknown-backend"));
    let error = Config::load(&path).err().unwrap();
    assert!(error.contains("unknown-backend"));
    for text in [
        format!("secret = \"{SECRET}\"\nmalformed TOML"),
        format!("{CONFIG}\nsecret = \"{SECRET}\""),
        CONFIG.replace("id = \"demo\"", "id = \"bad/id\""),
        CONFIG.replace("name = \"Demo printer\"", "name = \"\""),
        " ".repeat(1048577),
    ] {
        std::fs::write(&path, text).unwrap();
        let error = Config::load(&path).err().unwrap();
        assert!(!error.contains(SECRET));
    }
    let mut many = String::from("[backend]\nkind = \"simulated\"\n");
    for i in 0..65 {
        many.push_str(&format!(
            "[[printers]]\nid = \"p{i}\"\nname = \"Demo\"\nmodel = \"Demo\"\n"
        ));
    }
    std::fs::write(&path, many).unwrap();
    assert!(Config::load(&path).err().unwrap().contains("64 printers"));
}
#[cfg(unix)]
#[test]
fn config_permissions_are_checked_before_parsing() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), &format!("malformed {SECRET}"));
    for mode in [0o640, 0o604, 0o666] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        let output = cli(&path, &["printers"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(
            "Config is accessible to group or others. Run chmod 600 on the selected config file."
        ));
        assert!(!error.contains(SECRET));
    }
}
#[test]
fn config_environment_and_flag_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    for with_flag in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .args(["printers", "--json"])
            .arg("--data-dir")
            .arg(dir.path().join("data"));
        if with_flag {
            command
                .arg("--config")
                .arg(&path)
                .env("DUTCHMAN_PRINT_CONFIG", dir.path().join("missing"));
        } else {
            command.env("DUTCHMAN_PRINT_CONFIG", &path);
        }
        assert!(command.output().unwrap().status.success());
    }
    assert!(!cli(&path, &["serve", "--password", SECRET])
        .status
        .success());
}

struct FixtureBackend {
    inner: Arc<Simulated>,
    gate: Arc<tokio::sync::Semaphore>,
    entered: Arc<tokio::sync::Notify>,
    preview: PathBuf,
}
macro_rules! forward_job {
    ($method:ident) => {
        fn $method<'a>(
            &'a self,
            id: &'a str,
        ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
            self.inner.$method(id)
        }
    };
}
impl Backend for FixtureBackend {
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        Box::pin(async move {
            self.entered.notify_one();
            let permit = self.gate.acquire().await.map_err(|_| Error::Unavailable)?;
            permit.forget();
            let mut estimate = self.inner.prepare(id, path, printer, options).await?;
            estimate.preview = Some(self.preview.clone());
            Ok(estimate)
        })
    }
    forward_job!(start);
    forward_job!(cancel);
    forward_job!(pause);
    forward_job!(resume);
    forward_job!(job);
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}
#[tokio::test]
async fn in_flight_limit_and_optional_preview() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let preview = dir.path().join("preview.png");
    std::fs::write(&preview, b"\x89PNG\r\n\x1a\n").unwrap();
    let backend = Arc::new(FixtureBackend {
        inner: simulation(clock.clone()),
        gate: gate.clone(),
        entered: entered.clone(),
        preview,
    });
    let mut config = settings(dir.path(), clock);
    config.storage.uploads = 1;
    let app = router(backend, config);
    let first = app.clone();
    let waiting = tokio::spawn(async move { ready(&first).await });
    tokio::time::timeout(Duration::from_secs(30), entered.notified())
        .await
        .expect("preparation did not reach the mock backend");
    assert_eq!(
        send(
            &app,
            upload(&[("part.3mf", &model())], &[("printer", "demo")])
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    gate.add_permits(1);
    let job = waiting.await.unwrap();
    let id = job["id"].as_str().unwrap();
    let (status, headers, bytes) = send(&app, get(&format!("/api/v1/jobs/{id}/preview.png"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
    assert!(!serde_json::to_string(&job)
        .unwrap()
        .contains(dir.path().to_str().unwrap()));
}

#[tokio::test]
async fn optional_preview_refusals_keep_api_jobs_ready() {
    for case in [
        "missing",
        "small",
        "larger",
        "truncated",
        "wrong_type",
        "oversized",
        "odd_path",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let preview = dir.path().join("odd thumbnail name.png");
        let mut expected = b"\x89PNG\r\n\x1a\n".to_vec();
        match case {
            "missing" => (),
            "truncated" => std::fs::write(&preview, b"\x89PNG").unwrap(),
            "wrong_type" => std::fs::write(&preview, b"GIF89a").unwrap(),
            "oversized" => {
                std::fs::File::create(&preview)
                    .unwrap()
                    .set_len((16 << 20) + 1)
                    .unwrap();
            }
            _ => {
                if case == "larger" {
                    expected.resize(64 << 10, 0);
                }
                std::fs::write(&preview, &expected).unwrap();
            }
        }
        let clock = Arc::new(TestClock::default());
        let app = router(
            Arc::new(FixtureBackend {
                inner: simulation(clock.clone()),
                gate: Arc::new(tokio::sync::Semaphore::new(1)),
                entered: Arc::new(tokio::sync::Notify::new()),
                preview,
            }),
            settings(dir.path(), clock),
        );
        let job = ready(&app).await;
        assert_eq!(job["state"], "ready", "{case}");
        let id = job["id"].as_str().unwrap();
        let (status, headers, bytes) =
            send(&app, get(&format!("/api/v1/jobs/{id}/preview.png"))).await;
        if matches!(case, "small" | "larger" | "odd_path") {
            assert_eq!(status, StatusCode::OK, "{case}");
            assert_eq!(headers[header::CONTENT_TYPE], "image/png");
            assert_eq!(bytes, expected);
        } else {
            assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error":"This job has no preview."})
            );
        }
    }
}

#[tokio::test]
async fn confirmation_is_atomic_and_duplicate_headers_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let job = ready(&app).await;
    let path = format!("/api/v1/jobs/{}/start", job["id"].as_str().unwrap());
    let c = challenge(&app, "start", job["id"].as_str()).await;
    let path = format!("{path}?confirmation={}", c["id"].as_str().unwrap());
    let token = "e".repeat(64);
    let mut duplicate = action(&path, Some(&token));
    duplicate
        .headers_mut()
        .append("Plugin-Confirmation", token.parse().unwrap());
    assert_eq!(send(&app, duplicate).await.0, StatusCode::FORBIDDEN);
    let (first, second) = tokio::join!(
        send(&app, action(&path, Some(&token))),
        send(&app, action(&path, Some(&token)))
    );
    assert!(
        (first.0 == StatusCode::OK && second.0 == StatusCode::CONFLICT)
            || (second.0 == StatusCode::OK && first.0 == StatusCode::CONFLICT)
    );
}

struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[test]
fn serve_uses_environment_password_and_private_storage_on_loopback() {
    use std::io::{BufRead as _, Read as _};
    let dir = tempfile::tempdir().unwrap();
    let config = private_config(dir.path(), CONFIG);
    let data = dir.path().join("private-data");
    let mut child = Child(
        Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(config)
            .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(&data)
            .env("DUTCHMAN_PRINT_PASSWORD", SECRET)
            .env("DUTCHMAN_PRINT_USER", "test-user")
            .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    std::io::BufReader::new(child.0.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.contains(SECRET));
    let address = line
        .trim()
        .strip_prefix("dutchman-print: listening on http://")
        .unwrap();
    assert!(address.starts_with("127.0.0.1:"));
    for (path, auth, expected) in [
        ("/healthz", "".to_owned(), "200 OK"),
        ("/api/v1/printers", "".to_owned(), "401 Unauthorized"),
        (
            "/api/v1/printers",
            format!(
                "Authorization: Basic {}\r\n",
                base64::engine::general_purpose::STANDARD.encode(format!("test-user:{SECRET}"))
            ),
            "200 OK",
        ),
    ] {
        let mut connection = std::net::TcpStream::connect(address).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        write!(
            connection,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\n{auth}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {expected}")),
            "{response}"
        );
    }
    assert!(data.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[tokio::test]
async fn cli_snapshots_keep_clock_progress_and_expire_files() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let first = simulation(clock.clone());
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let id = "0123456789abcdef0123456789abcdef";
    std::fs::create_dir(dir.path().join(id)).unwrap();
    first
        .prepare(id, &input, "demo", Options::default())
        .await
        .unwrap();
    first.start(id).await.unwrap();
    clock.advance(10);
    let saved = dir.path().join("simulation.json");
    first.save(&saved).unwrap();
    clock.advance(10);
    let second = simulation(clock.clone());
    second.restore(&saved).unwrap();
    let job = second.job(id).await.unwrap();
    assert_eq!(job.state, JobState::Printing);
    assert!(job.progress.unwrap() > 0.3);
    second.pause("demo").await.unwrap();
    second.save(&saved).unwrap();
    clock.advance(100);
    let third = simulation(clock.clone());
    third.restore(&saved).unwrap();
    assert_eq!(third.job(id).await.unwrap().progress, job.progress);
    clock.advance(3601);
    third.restore(&saved).unwrap();
    assert!(matches!(third.job(id).await, Err(Error::NotFound)));
    assert!(!dir.path().join(id).exists());
}

#[tokio::test]
async fn raw_3mf_uploads_use_query_fields_and_the_same_limits() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let backend = simulation(clock.clone());
    let mut config = settings(dir.path(), clock);
    config.storage.max_upload = model().len() as u64;
    let app = router(backend, config);
    for content_type in [
        "model/3mf",
        "application/vnd.ms-package.3dmanufacturing-3dmodel+xml",
    ] {
        let request = Request::post("/api/v1/jobs?printer=demo&name=Bracket&printer_profile=Demo&print_profile=Fine&filament_profile=PLA")
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(model())).unwrap();
        let job = accepted(&app, request, 201).await;
        assert_eq!(job["name"], "Bracket");
        assert_eq!(job["state"], "ready");
        let saved = dir
            .path()
            .join(job["id"].as_str().unwrap())
            .join("input.3mf");
        assert_eq!(std::fs::read(saved).unwrap(), model());
    }
    for (query, content_type, bytes, status) in [
        ("printer=demo", "text/plain", model(), 415),
        ("printer=demo", "model/3mf", vec![0; model().len() + 1], 413),
        ("printer=demo", "model/3mf", b"not a zip".to_vec(), 400),
        ("printer=demo&printer=demo", "model/3mf", model(), 400),
        ("printer=demo&unknown=x", "model/3mf", model(), 400),
        ("name=Bracket", "model/3mf", model(), 400),
    ] {
        let request = Request::post(format!("/api/v1/jobs?{query}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(bytes))
            .unwrap();
        let error = accepted(&app, request, status).await;
        assert!(error["error"].as_str().is_some_and(|text| !text.is_empty()));
        if status == 415 {
            assert!(error["error"].as_str().unwrap().contains("model/3mf"));
        }
    }
    let request = Request::post("/api/v1/jobs?printer=demo")
        .header(header::CONTENT_TYPE, "model/3mf")
        .body(Body::from(model()))
        .unwrap();
    assert_eq!(accepted(&app, request, 201).await["name"], "input.3mf");
    assert_eq!(
        accepted(&app, get("/healthz"), 200).await,
        json!({"service":"dutchman-print", "api":1})
    );
    assert_eq!(send(&app, get("/printers")).await.0, 404);
}

#[tokio::test]
async fn raw_3mf_checks_zip_budgets_and_removes_failed_uploads() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    for (entries, bytes, body) in [
        (1, 2 << 30, model()),
        (5000, 1, model()),
        (
            5000,
            2 << 30,
            zip(&[("3D/a.model", b"x"), ("../bad", b"x")]),
        ),
    ] {
        let mut config = settings(dir.path(), clock.clone());
        config.storage.zip.entries = entries;
        config.storage.zip.bytes = bytes;
        let app = router(simulation(clock.clone()), config);
        let request = Request::post("/api/v1/jobs?printer=demo")
            .header(header::CONTENT_TYPE, "model/3mf")
            .body(Body::from(body))
            .unwrap();
        accepted(&app, request, 400).await;
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn option_like_profiles_are_refused_by_api_cli_and_config() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let path = private_config(dir.path(), CONFIG);
    let message = "Profile names can't start with '-'. Choose a name without a leading hyphen.";
    for field in ["printer_profile", "print_profile", "filament_profile"] {
        let error = accepted(
            &app,
            upload(
                &[("part.3mf", &model())],
                &[("printer", "demo"), (field, "--post-process=command")],
            ),
            400,
        )
        .await;
        assert_eq!(error["error"], message);
        let request = Request::post(format!(
            "/api/v1/jobs?printer=demo&{field}=--post-process%3Dcommand"
        ))
        .header(header::CONTENT_TYPE, "model/3mf")
        .body(Body::from(model()))
        .unwrap();
        assert_eq!(accepted(&app, request, 400).await["error"], message);
        let flag = format!("--{}=--post-process=command", field.replace('_', "-"));
        let output = cli(
            &path,
            &[
                "print",
                input.to_str().unwrap(),
                "--printer",
                "demo",
                "--json",
                &flag,
            ],
        );
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        std::fs::write(
            &path,
            format!("{CONFIG}{field} = \"--post-process=command\"\n"),
        )
        .unwrap();
        assert_eq!(Config::load(&path).err().unwrap(), message);
        std::fs::write(&path, CONFIG).unwrap();
    }
}

#[test]
fn profile_validation_keeps_plain_text_and_length_limits() {
    for value in ["", " ", "a\nb", "a\0b", &"a".repeat(257)] {
        let options = Options {
            print_profile: Some(value.into()),
            ..Default::default()
        };
        assert!(options.validate().is_err(), "{value:?}");
    }
    for value in ["-preset", "--post-process=command"] {
        assert_eq!(
            Options {
                filament_profile: Some(value.into()),
                ..Default::default()
            }
            .validate(),
            Err(
                "Profile names can't start with '-'. Choose a name without a leading hyphen."
                    .into()
            )
        );
    }
    for value in ["Fine - quality", "PLA; name=value", &"a".repeat(256)] {
        assert!(Options {
            printer_profile: Some(value.into()),
            ..Default::default()
        }
        .validate()
        .is_ok());
    }
}

#[tokio::test]
async fn challenges_bind_actions_observations_expiry_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let c = challenge(&app, "start", Some(id)).await;
    let query = format!("?confirmation={}", c["id"].as_str().unwrap());
    let token = "1".repeat(64);
    assert_eq!(
        send(
            &app,
            action(&format!("/api/v1/printers/demo/clear{query}"), Some(&token))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(
            &app,
            action(&format!("/api/v1/jobs/{id}/start{query}"), None)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // Another clear changes neither the job nor state; the start can still be used.
    assert_eq!(
        send(
            &app,
            action(&format!("/api/v1/jobs/{id}/start{query}"), Some(&token))
        )
        .await
        .0,
        StatusCode::OK
    );
    drop(app);
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await["state"],
        "printing"
    );
    assert_eq!(
        send(
            &app,
            action(&format!("/api/v1/jobs/{id}/start{query}"), Some(&token))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let request = confirmed(&app, "/api/v1/printers/demo/pause", &token).await;
    assert_eq!(send(&app, request).await.0, StatusCode::CONFLICT); // durable header reuse
                                                                   // Progress moves while a print runs; a pause confirmed a moment ago still applies.
    let c = challenge(&app, "pause", None).await;
    let stale = challenge(&app, "pause", None).await;
    clock.advance(1);
    let request = action(
        &format!(
            "/api/v1/printers/demo/pause?confirmation={}",
            c["id"].as_str().unwrap()
        ),
        Some(&"2".repeat(64)),
    );
    assert_eq!(send(&app, request).await.0, StatusCode::OK);
    // A pause confirmed while the printer was printing no longer applies once it is paused.
    let request = action(
        &format!(
            "/api/v1/printers/demo/pause?confirmation={}",
            stale["id"].as_str().unwrap()
        ),
        Some(&"5".repeat(64)),
    );
    let result = send(&app, request).await;
    assert_eq!(result.0, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&result.2).contains("printer changed"));
    let c = challenge(&app, "resume", None).await;
    clock.advance(60);
    assert_eq!(
        send(
            &app,
            action(
                &format!(
                    "/api/v1/printers/demo/resume?confirmation={}",
                    c["id"].as_str().unwrap()
                ),
                Some(&"3".repeat(64))
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let request = confirmed(&app, &format!("/api/v1/jobs/{id}/cancel"), &"4".repeat(64)).await;
    assert_eq!(send(&app, request).await.0, StatusCode::OK);
}

#[tokio::test]
async fn simulated_stop_matches_its_advertised_support() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let request = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &"e".repeat(64)).await;
    accepted(&app, request, 200).await;
    let request = confirmed(&app, "/api/v1/printers/demo/stop", &"f".repeat(64)).await;
    let printer = accepted(&app, request, 200).await;
    assert_eq!(printer["state"], "idle");
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await["state"],
        "cancelled"
    );
}

fn queue_json(path: &str, value: Value) -> Request<Body> {
    Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}
async fn queue_add(app: &Router, target: &str) -> Value {
    let job = accepted(
        app,
        upload(&[("part.3mf", &model())], &[("printer", "demo")]),
        201,
    )
    .await;
    accepted(
        app,
        queue_json("/api/v1/queue", json!({"job":job["id"],"target":target})),
        201,
    )
    .await
}
async fn queue_clear(app: &Router, printer: &str) {
    let c = accepted(
        app,
        queue_json(
            "/api/v1/confirmations",
            json!({"action":"clear","printer":printer}),
        ),
        201,
    )
    .await;
    let request = queue_json(
        &format!("/api/v1/printers/{printer}/clear"),
        json!({"confirmation":c["id"]}),
    );
    let (mut parts, body) = request.into_parts();
    parts.headers.insert(
        "Plugin-Confirmation",
        dutchman_print::new_job_id()
            .unwrap()
            .repeat(2)
            .parse()
            .unwrap(),
    );
    assert_eq!(
        send(app, Request::from_parts(parts, body)).await.0,
        StatusCode::NO_CONTENT
    );
}
fn queue_dispatch(id: &str, confirmation: &Value) -> Request<Body> {
    let request = queue_json(
        &format!("/api/v1/queue/{id}/dispatch"),
        json!({"confirmation":confirmation["id"]}),
    );
    let (mut parts, body) = request.into_parts();
    parts.headers.insert(
        "Plugin-Confirmation",
        dutchman_print::new_job_id()
            .unwrap()
            .repeat(2)
            .parse()
            .unwrap(),
    );
    Request::from_parts(parts, body)
}
// Rebuild both the router and backend: no in-memory queue or jobs survive.
#[tokio::test]
async fn farm_queue_restart_after_add_move_confirm_and_refusal() {
    for point in ["add", "move", "confirm", "refusal"] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        let first = queue_add(&app, "any").await;
        let second = queue_add(&app, "demo").await;
        let id = second["id"].as_str().unwrap();
        if point != "add" {
            accepted(
                &app,
                queue_json(&format!("/api/v1/queue/{id}/move"), json!({"position":0})),
                200,
            )
            .await;
        }
        if matches!(point, "confirm" | "refusal") {
            queue_clear(&app, "demo").await;
            let c = accepted(
                &app,
                queue_json(
                    &format!("/api/v1/queue/{id}/confirmations"),
                    json!({"printer":"demo"}),
                ),
                201,
            )
            .await;
            if point == "refusal" {
                // Missing machine acknowledgement refuses dispatch before Start.
                assert_eq!(
                    send(
                        &app,
                        queue_json(
                            &format!("/api/v1/queue/{id}/dispatch"),
                            json!({"confirmation":c["id"]})
                        )
                    )
                    .await
                    .0,
                    StatusCode::FORBIDDEN
                );
            }
        }
        let before = accepted(&app, get("/api/v1/queue"), 200).await;
        let expected = if point == "add" {
            vec![first["id"].clone(), second["id"].clone()]
        } else {
            vec![second["id"].clone(), first["id"].clone()]
        };
        assert_eq!(
            before
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].clone())
                .collect::<Vec<_>>(),
            expected
        );
        drop(app);
        let backend = simulation(clock.clone());
        let app = router(backend.clone(), settings(dir.path(), clock));
        let after = accepted(&app, get("/api/v1/queue"), 200).await;
        assert_eq!(after, before, "restart after {point}");
        assert!(after
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["attempted"] == false));
        assert_eq!(
            backend.printer("demo").await.unwrap().state,
            PrinterState::Idle
        );
    }
}

#[tokio::test]
async fn farm_queue_fifo_moves_remove_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let first = queue_add(&app, "any").await;
    let second = queue_add(&app, "demo").await;
    let ids = |v: &Value| {
        v.as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&accepted(&app, get("/api/v1/queue"), 200).await),
        vec![first["id"].clone(), second["id"].clone()]
    );
    accepted(
        &app,
        queue_json(
            &format!("/api/v1/queue/{}/move", second["id"].as_str().unwrap()),
            json!({"position":0}),
        ),
        200,
    )
    .await;
    clock.advance(7200);
    drop(app);
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    assert_eq!(
        ids(&accepted(&app, get("/api/v1/queue"), 200).await),
        vec![second["id"].clone(), first["id"].clone()]
    );
    let request = Request::delete(format!("/api/v1/queue/{}", first["id"].as_str().unwrap()))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, request).await.0, StatusCode::NO_CONTENT);
    assert_eq!(
        ids(&accepted(&app, get("/api/v1/queue"), 200).await),
        vec![second["id"].clone()]
    );
}
#[tokio::test]
async fn farm_queue_dispatch_requires_confirmation_and_keeps_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let entry = queue_add(&app, "any").await;
    let id = entry["id"].as_str().unwrap();
    // Uncleared beds cannot be proposed or challenged.
    let p = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert!(p[0]["printer"].is_null());
    assert_eq!(
        send(
            &app,
            queue_json(
                &format!("/api/v1/queue/{id}/confirmations"),
                json!({"printer":"demo"})
            )
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    queue_clear(&app, "demo").await;
    let c = accepted(
        &app,
        queue_json(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"demo"}),
        ),
        201,
    )
    .await;
    assert_eq!(
        send(
            &app,
            queue_json(
                &format!("/api/v1/queue/{id}/dispatch"),
                json!({"confirmation":c["id"]})
            )
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        accepted(&app, get("/api/v1/queue"), 200)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    clock.advance(61);
    assert_eq!(
        send(&app, queue_dispatch(id, &c)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        accepted(&app, get("/api/v1/queue"), 200)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    queue_clear(&app, "demo").await;
    // Clearance is fresh again, but the previous Start challenge has expired.
    assert_eq!(
        send(&app, queue_dispatch(id, &c)).await.0,
        StatusCode::CONFLICT
    );
    let c = accepted(
        &app,
        queue_json(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"demo"}),
        ),
        201,
    )
    .await;
    let job = accepted(&app, queue_dispatch(id, &c), 200).await;
    assert_eq!(job["state"], "printing");
    assert!(accepted(&app, get("/api/v1/queue"), 200)
        .await
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        send(&app, queue_dispatch(id, &c)).await.0,
        StatusCode::NOT_FOUND
    );
}
#[tokio::test]
async fn farm_queue_one_printer_per_proposal_and_cross_printer_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let config = format!("{CONFIG}\n[[printers]]\nid='second'\nname='Second'\nmodel='Example model'\n[[printers]]\nid='incompatible'\nname='Other'\nmodel='Example model'\nprinter_profile='Other profile'\n");
    let backend =
        Arc::new(Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap());
    let app = router(backend, settings(dir.path(), clock));
    let a = queue_add(&app, "any").await;
    let b = queue_add(&app, "any").await;
    queue_add(&app, "any").await;
    for p in ["demo", "second", "incompatible"] {
        queue_clear(&app, p).await;
    }
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(proposals[0]["printer"], "demo");
    assert_eq!(proposals[1]["printer"], "second");
    assert!(proposals[2]["printer"].is_null());
    let id = b["id"].as_str().unwrap();
    let c = accepted(
        &app,
        queue_json(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"second"}),
        ),
        201,
    )
    .await;
    let job = accepted(&app, queue_dispatch(id, &c), 200).await;
    assert_eq!(job["printer"], "second");
    assert_ne!(job["id"], b["job"]);
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(proposals[0]["id"], a["id"]);
    assert_eq!(proposals[0]["printer"], "demo");
    assert!(proposals[1]["printer"].is_null()); // busy second and incompatible third are skipped
}

#[derive(Default)]
struct QueueStartGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    fail_lookup: AtomicBool,
}
struct QueueBackend {
    inner: Simulated,
    starts: AtomicU64,
    fail: bool,
    start_gate: Option<Arc<QueueStartGate>>,
}
impl Backend for QueueBackend {
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        self.inner.stop(printer, identity, name, path)
    }
    fn bed_ready(&self, printer: &str, detail: Option<&str>) -> bool {
        (printer == "monitor" && detail == Some("READY"))
            || (printer == "demo" && self.start_gate.is_some())
    }
    fn controls(&self, printer: &str) -> Vec<&'static str> {
        if printer == "monitor" {
            Vec::new()
        } else {
            dutchman_print::backend::ALL_CONTROLS.to_vec()
        }
    }
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(printer)
    }
    fn restore_jobs<'a>(&'a self, path: &'a Path) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.restore_jobs(path)
    }
    fn persist_jobs<'a>(&'a self, path: &'a Path) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.persist_jobs(path)
    }
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        Box::pin(async {
            let mut printers = self.inner.printers().await?;
            for p in &mut printers {
                p.controls = self.controls(&p.id).iter().map(|s| s.to_string()).collect();
                if p.id == "busy" {
                    p.state = PrinterState::Busy;
                }
                if p.id == "monitor" {
                    p.detail = Some("READY".into());
                }
            }
            Ok(printers)
        })
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        self.inner.prepare(id, path, printer, options)
    }
    fn start<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            let previous = self.starts.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.start_gate {
                if previous == 0 {
                    gate.entered.notify_one();
                    tokio::time::timeout(Duration::from_secs(30), gate.release.notified())
                        .await
                        .unwrap();
                }
            }
            if self.fail {
                // The simulated printer accepts Start, but its reply is lost.
                self.inner.start(id).await?;
                Err(Error::Refused(
                    "Start outcome is uncertain. Read job status.".into(),
                ))
            } else {
                self.inner.start(id).await
            }
        })
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.cancel(id)
    }
    fn pause<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.pause(id)
    }
    fn resume<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.resume(id)
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, String> {
        Box::pin(async move {
            if self
                .start_gate
                .as_ref()
                .is_some_and(|gate| gate.fail_lookup.load(Ordering::SeqCst))
            {
                return Err(Error::Unavailable);
            }
            self.inner.job_printer(id).await
        })
    }
    fn job<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.job(id)
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}
#[tokio::test]
async fn farm_queue_uncertain_dispatch_is_never_retried_even_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let backend = Arc::new(QueueBackend {
        inner: Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap(),
        starts: AtomicU64::new(0),
        fail: true,
        start_gate: None,
    });
    let app = router(backend.clone(), settings(dir.path(), clock.clone()));
    let entry = queue_add(&app, "demo").await;
    let tail = queue_add(&app, "any").await;
    let id = entry["id"].as_str().unwrap();
    queue_clear(&app, "demo").await;
    let c = accepted(
        &app,
        queue_json(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"demo"}),
        ),
        201,
    )
    .await;
    assert_eq!(
        send(&app, queue_dispatch(id, &c)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    let list = accepted(&app, get("/api/v1/queue"), 200).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["id"], entry["id"]);
    assert_eq!(list[1]["id"], tail["id"]);
    assert_eq!(list[0]["attempted"], true);
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert!(proposals
        .as_array()
        .unwrap()
        .iter()
        .all(|proposal| proposal["id"] != entry["id"] || proposal["printer"].is_null()));
    assert!(list[0]["reason"].as_str().unwrap().contains("uncertain"));
    assert_eq!(
        send(&app, queue_dispatch(id, &c)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    let list = accepted(&app, get("/api/v1/queue"), 200).await;
    drop(app);
    let restored = Arc::new(QueueBackend {
        inner: Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap(),
        starts: AtomicU64::new(0),
        fail: false,
        start_gate: None,
    });
    let app = router(restored.clone(), settings(dir.path(), clock));
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, list);
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert!(proposals
        .as_array()
        .unwrap()
        .iter()
        .all(|proposal| proposal["id"] != entry["id"] || proposal["printer"].is_null()));
    exact_problem(&app, queue_dispatch(id, &c), 409,
        "Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically.").await;
    assert_eq!(restored.starts.load(Ordering::SeqCst), 0);
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    let stopped = accepted(
        &app,
        confirmed(
            &app,
            "/api/v1/printers/demo/stop",
            &dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .await,
        200,
    )
    .await;
    assert_eq!(stopped["state"], "idle");
    assert_eq!(stopped["needs_clearing"], true);
    assert_eq!(restored.starts.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn farm_queue_skips_monitoring_busy_and_filter_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let config = format!("{CONFIG}\n[[printers]]\nid='monitor'\nname='Monitor'\nmodel=''\n[[printers]]\nid='busy'\nname='Busy'\nmodel=''\n");
    let backend = Arc::new(QueueBackend {
        inner: Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap(),
        starts: AtomicU64::new(0),
        fail: false,
        start_gate: None,
    });
    let app = router(backend, settings(dir.path(), clock));
    let first = queue_add(&app, "any").await;
    let second = queue_add(&app, "any").await;
    queue_clear(&app, "demo").await;
    let p = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(p[0]["printer"], "demo");
    assert!(p[1]["printer"].is_null());
    let request = Request::delete(format!("/api/v1/queue/{}", second["id"].as_str().unwrap()))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, request).await.0, StatusCode::NO_CONTENT);
    let request = Request::delete(format!("/api/v1/queue/{}", first["id"].as_str().unwrap()))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, request).await.0, StatusCode::NO_CONTENT);
    accepted(
        &app,
        queue_json(
            "/api/v1/queue",
            json!({"job":second["job"],"target":"any","kind":"prusalink"}),
        ),
        201,
    )
    .await;
    let p = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert!(p[0]["printer"].is_null());
    accepted(
        &app,
        queue_json(
            "/api/v1/queue",
            json!({"job":first["job"],"target":"any","profile":"Different preset"}),
        ),
        201,
    )
    .await;
    let p = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert!(p[0]["printer"].is_null());
    assert!(p[1]["printer"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn farm_queue_cli_round_trip_uses_the_server_and_human_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let file = dir.path().join("test.3mf");
    std::fs::write(&file, model()).unwrap();
    async fn call(url: &str, args: Vec<String>) -> Output {
        let url = url.to_string();
        tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .args(["queue", "--json", "--server", &url])
                .args(args)
                .env_remove("DUTCHMAN_PRINT_PASSWORD")
                .stdin(Stdio::null())
                .output()
                .unwrap()
        })
        .await
        .unwrap()
    }
    let out = call(
        &url,
        vec![
            "add".into(),
            file.to_string_lossy().into_owned(),
            "--printer".into(),
            "demo".into(),
        ],
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let entry: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = entry["id"].as_str().unwrap().to_string();
    for args in [
        vec!["list".into()],
        vec!["proposals".into()],
        vec!["move".into(), id.clone(), "0".into()],
    ] {
        let out = call(&url, args).await;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = call(
        &url,
        vec![
            "dispatch".into(),
            id.clone(),
            "--printer".into(),
            "demo".into(),
            "--bed-clear".into(),
        ],
    )
    .await;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs confirmation"));
    let out = call(
        &url,
        vec![
            "dispatch".into(),
            id.clone(),
            "--printer".into(),
            "demo".into(),
            "--bed-clear".into(),
            "--yes".into(),
        ],
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(job["state"], "printing");
    let out = call(&url, vec!["list".into()]).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!([])
    );
    let out = call(
        &url,
        vec![
            "add".into(),
            file.to_string_lossy().into_owned(),
            "--printer".into(),
            "demo".into(),
        ],
    )
    .await;
    assert!(out.status.success());
    let entry: Value = serde_json::from_slice(&out.stdout).unwrap();
    let out = call(
        &url,
        vec!["remove".into(), entry["id"].as_str().unwrap().into()],
    )
    .await;
    assert!(out.status.success());
    server.abort();
}

#[tokio::test]
async fn farm_queue_in_flight_dispatch_reserves_sensor_ready_printer() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let gate = Arc::new(QueueStartGate::default());
    let backend = Arc::new(QueueBackend {
        inner: Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap(),
        starts: AtomicU64::new(0),
        fail: false,
        start_gate: Some(gate.clone()),
    });
    let app = router(backend.clone(), settings(dir.path(), clock.clone()));
    let first = queue_add(&app, "demo").await;
    let second = queue_add(&app, "demo").await;
    let first_id = first["id"].as_str().unwrap();
    let second_id = second["id"].as_str().unwrap();
    let challenge_path = |id| format!("/api/v1/queue/{id}/confirmations");
    let move_path = |id| format!("/api/v1/queue/{id}/move");
    let first_challenge = accepted(
        &app,
        queue_json(&challenge_path(first_id), json!({"printer":"demo"})),
        201,
    )
    .await;
    // Obtain a valid, bound challenge for the second entry before either Start.
    accepted(
        &app,
        queue_json(&move_path(second_id), json!({"position":0})),
        200,
    )
    .await;
    let second_challenge = accepted(
        &app,
        queue_json(&challenge_path(second_id), json!({"printer":"demo"})),
        201,
    )
    .await;
    accepted(
        &app,
        queue_json(&move_path(first_id), json!({"position":0})),
        200,
    )
    .await;
    let request = queue_dispatch(first_id, &first_challenge);
    let dispatch_app = app.clone();
    let dispatch = tokio::spawn(async move { send(&dispatch_app, request).await });
    tokio::time::timeout(Duration::from_secs(30), gate.entered.notified())
        .await
        .unwrap();
    // The reservation must apply even when the attempted entry is now later in FIFO.
    accepted(
        &app,
        queue_json(&move_path(second_id), json!({"position":0})),
        200,
    )
    .await;
    let printers = accepted(&app, get("/api/v1/printers"), 200).await;
    assert_eq!(printers[0]["state"], "idle");
    assert_eq!(printers[0]["needs_clearing"], false);
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(proposals[0]["id"], second["id"]);
    assert!(proposals
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["printer"].is_null()));
    assert_eq!(
        send(
            &app,
            queue_json(&challenge_path(second_id), json!({"printer":"demo"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&app, queue_dispatch(second_id, &second_challenge))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    // A missing binding lookup must not silently release the unknown reservation.
    gate.fail_lookup.store(true, Ordering::SeqCst);
    assert_eq!(
        send(&app, get("/api/v1/queue/proposals")).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    gate.fail_lookup.store(false, Ordering::SeqCst);
    gate.release.notify_one();
    let (status, _, _) = tokio::time::timeout(Duration::from_secs(30), dispatch)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    let entries = accepted(&app, get("/api/v1/queue"), 200).await;
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["id"], second["id"]);
    // After the first job completes, the remaining entry can be proposed and started.
    clock.advance(120);
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(proposals[0]["printer"], "demo");
    let challenge = accepted(
        &app,
        queue_json(&challenge_path(second_id), json!({"printer":"demo"})),
        201,
    )
    .await;
    accepted(&app, queue_dispatch(second_id, &challenge), 200).await;
    assert_eq!(backend.starts.load(Ordering::SeqCst), 2);
}

#[test]
fn large_history_cli_counts_retained_records_and_reports_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let config = private_config(dir.path(), CONFIG);
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let mut bytes = Vec::new();
    for id in 0..20000 {
        let row = serde_json::json!({
            "printer": if id % 2 == 0 { "a" } else { "b" },
            "printer_kind": "simulated", "job_id": id.to_string(),
            "job_name": "Synthetic", "file_name": null, "file_size": null,
            "source": null, "outcome": if id % 2 == 0 { "done" } else { "failed" },
            "started_at": "2026-10-01T00:00:00Z", "ended_at": "2026-10-01T00:01:00Z",
            "duration_seconds": 60, "estimate": null
        });
        serde_json::to_writer(&mut bytes, &row).unwrap();
        bytes.push(b'\n');
    }
    let path = dir.path().join("data/history.jsonl");
    std::fs::write(&path, &bytes).unwrap();
    for args in [
        vec!["history", "--json"],
        vec!["history", "--printer", "a", "--json"],
        vec!["history", "--outcome", "done", "--json"],
        vec!["history", "--since", "2026-10-01T00:01:00Z", "--json"],
        vec!["history", "--limit", "1", "--json"],
        vec!["history", "--summary", "--json"],
        vec!["history", "--csv"],
        vec!["history"],
    ] {
        let result = cli(&config, &args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(
            "Cannot store print history in history.jsonl. Check permissions, available space and file contents in the private data folder."
        ));
        if args.contains(&"--json") {
            let error: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert!(error["error"].is_string(), "{error}");
        } else {
            assert!(result.stdout.is_empty());
        }
    }
    // Retain the newest 10,000 of the 20,000 synthetic records.
    let boundary = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .nth(9999)
        .unwrap()
        .0
        + 1;
    std::fs::write(&path, &bytes[boundary..]).unwrap();
    for (extra, count) in [
        (vec![], 100),
        (vec!["--limit", "10000"], 10000),
        (vec!["--printer", "a", "--limit", "10000"], 5000),
        (vec!["--outcome", "failed", "--limit", "10000"], 5000),
        (
            vec!["--since", "2026-10-01T00:01:00Z", "--limit", "10000"],
            10000,
        ),
        (
            vec!["--printer", "a", "--outcome", "failed", "--limit", "10000"],
            0,
        ),
    ] {
        let mut args = vec!["history", "--json"];
        args.extend(extra);
        let result = cli(&config, &args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(rows.len(), count);
        if count == 10000 {
            assert_eq!(rows[0]["job_id"], "19999");
            assert_eq!(rows.last().unwrap()["job_id"], "10000");
        }
    }
    let result = cli(&config, &["history", "--summary", "--json"]);
    assert!(result.status.success());
    let summary: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(summary["total"]["jobs"], 10000);
    assert_eq!(summary["total"]["done"], 5000);
    assert_eq!(summary["total"]["failed"], 5000);
    assert_eq!(summary["total"]["total_seconds"], 600000);
    assert_eq!(summary["total"]["average_seconds"], 60.0);
    let text = cli(&config, &["history", "--limit", "10000"]);
    assert!(text.status.success());
    assert_eq!(
        String::from_utf8(text.stdout).unwrap().lines().count(),
        10000
    );
    let csv = cli(&config, &["history", "--csv", "--limit", "10000"]);
    assert!(csv.status.success());
    assert_eq!(
        String::from_utf8(csv.stdout).unwrap().lines().count(),
        10001
    );
}

#[test]
fn persistent_history_cli_filters_and_preserves_input_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    let input = dir.path().join("original-part.3mf");
    std::fs::write(&input, model()).unwrap();
    let prepared = cli(
        &path,
        &[
            "print",
            input.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ],
    );
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let job: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    let cancelled = cli(&path, &["cancel", job["id"].as_str().unwrap(), "--yes"]);
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    for _ in 0..2 {
        let result = cli(
            &path,
            &[
                "history",
                "--printer",
                "demo",
                "--outcome",
                "cancelled",
                "--since",
                "2020-01-01T00:00:00Z",
                "--limit",
                "1",
                "--json",
            ],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["file_name"], "original-part.3mf");
        assert_eq!(rows[0]["source"], "original-part.3mf");
        assert_eq!(rows[0]["file_size"], model().len());
        assert_eq!(rows[0]["started_at"], Value::Null);
        assert_eq!(rows[0]["duration_seconds"], Value::Null);
    }
    let text = cli(&path, &["history"]);
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("demo cancelled original-part.3mf"));
    assert!(!cli(&path, &["history", "--since", "yesterday"])
        .status
        .success());
    assert!(!cli(&path, &["history", "--limit", "10001"])
        .status
        .success());
    std::fs::write(
        dir.path().join("data/history.jsonl"),
        b"corrupt complete line\n",
    )
    .unwrap();
    let prepared = cli(
        &path,
        &[
            "print",
            input.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ],
    );
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let job: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    let cancelled = cli(&path, &["cancel", job["id"].as_str().unwrap(), "--yes"]);
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    assert!(!cli(&path, &["history", "--json"]).status.success());
}

#[tokio::test]
async fn persistent_history_api_archives_before_expiry_and_keeps_confirmation_checks() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let start = format!("/api/v1/jobs/{id}/start");
    assert_eq!(
        send(&app, action(&start, None)).await.0,
        StatusCode::FORBIDDEN
    );
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    accepted(&app, confirmed(&app, &start, &token()).await, 200).await;
    accepted(
        &app,
        confirmed(&app, "/api/v1/printers/demo/pause", &token()).await,
        200,
    )
    .await;
    clock.advance(3601);
    // A paused job stays tracked after the ordinary one-hour expiry.
    let paused = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(paused["state"], "paused");
    accepted(
        &app,
        confirmed(&app, "/api/v1/printers/demo/resume", &token()).await,
        200,
    )
    .await;
    clock.advance(120);
    expire_on_mutation(&app).await;
    assert_eq!(
        send(&app, get(&format!("/api/v1/jobs/{id}"))).await.0,
        StatusCode::NOT_FOUND
    );
    let rows = accepted(&app, get("/api/v1/history?outcome=done"), 200).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["job_id"], id);
    assert_eq!(rows[0]["file_name"], "bracket.3mf");
    assert_eq!(rows[0]["source"], "bracket.3mf");
    assert_eq!(rows[0]["job_name"], "Bracket");
    assert_eq!(rows[0]["printer_kind"], "simulated");
    drop(app);
    let restarted = router(simulation(clock.clone()), settings(dir.path(), clock));
    let again = accepted(&restarted, get("/api/v1/history?outcome=done"), 200).await;
    assert_eq!(again, rows);
    let clear = accepted(&restarted, get("/api/v1/history?outcome=bed_clear"), 200).await;
    assert_eq!(clear.as_array().unwrap().len(), 1);
    std::fs::write(dir.path().join("history.jsonl"), b"corrupt complete line\n").unwrap();
    let job = ready(&restarted).await;
    let id = job["id"].as_str().unwrap();
    let cancelled = accepted(
        &restarted,
        confirmed(&restarted, &format!("/api/v1/jobs/{id}/cancel"), &token()).await,
        200,
    )
    .await;
    assert_eq!(cancelled["state"], "cancelled");
    let status = accepted(&restarted, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(status["state"], "cancelled");
    assert_eq!(
        send(&restarted, get("/api/v1/history")).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

fn scenario_app(dir: &Path, extra: &str) -> (Router, Arc<TestClock>) {
    let clock = Arc::new(TestClock::default());
    let config: Config = toml::from_str(&format!("{CONFIG}{extra}")).unwrap();
    let simulated = Arc::new(Simulated::new(config, clock.clone()).unwrap());
    (router(simulated, settings(dir, clock.clone())), clock)
}
async fn demo_status(app: &Router) -> Value {
    let all = accepted(app, get("/api/v1/printers"), 200).await;
    all.as_array().unwrap()[0].clone()
}
async fn try_challenge(app: &Router, action: &str, job: Option<&str>) -> StatusCode {
    send(
        app,
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":action,"printer":"demo","job":job}).to_string(),
            ))
            .unwrap(),
    )
    .await
    .0
}
async fn upload_job(app: &Router) -> Result<Value, StatusCode> {
    let (status, _, body) = send(
        app,
        upload(
            &[("bracket.3mf", &model())],
            &[("printer", "demo"), ("name", "Bracket")],
        ),
    )
    .await;
    if status == StatusCode::CREATED {
        Ok(serde_json::from_slice(&body).unwrap())
    } else {
        Err(status)
    }
}

#[tokio::test]
async fn default_simulated_printer_is_healthy_and_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = scenario_app(dir.path(), "");
    let printer = demo_status(&app).await;
    assert_eq!(printer["state"], "idle");
    assert!(printer["detail"].is_null());
    assert_eq!(printer["needs_clearing"], true);
    let job = ready(&app).await;
    assert_eq!(job["state"], "ready");
}

#[tokio::test]
async fn offline_scenario_reports_offline_and_refuses_every_action() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = scenario_app(dir.path(), "offline = true\n");
    let printer = demo_status(&app).await;
    assert_eq!(printer["state"], "offline");
    assert!(printer["detail"].as_str().is_some());
    assert!(printer["job_name"].is_null());
    assert_eq!(
        upload_job(&app).await.unwrap_err(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    for action in ["start", "clear", "stop", "pause", "resume", "cancel"] {
        assert_ne!(
            try_challenge(&app, action, None).await,
            StatusCode::CREATED,
            "{action}"
        );
    }
}

#[tokio::test]
async fn fault_scenarios_report_their_state_and_refuse_start() {
    for (fault, state) in [("error", "error"), ("attention", "attention")] {
        let dir = tempfile::tempdir().unwrap();
        let (app, _) = scenario_app(dir.path(), &format!("fault = \"{fault}\"\n"));
        let printer = demo_status(&app).await;
        assert_eq!(printer["state"], state);
        assert!(printer["detail"].as_str().unwrap().contains("simulated"));
        let job = upload_job(&app).await.unwrap();
        let id = job["id"].as_str().unwrap();
        assert_ne!(
            try_challenge(&app, "start", Some(id)).await,
            StatusCode::CREATED
        );
        // The backend itself refuses too, not only the safety layer.
        let config: Config = toml::from_str(&format!("{CONFIG}fault = \"{fault}\"\n")).unwrap();
        let clock = Arc::new(TestClock::default());
        let simulated = Simulated::new(config, clock).unwrap();
        let path = dir.path().join("job.3mf");
        std::fs::write(&path, model()).unwrap();
        simulated
            .prepare("j1", &path, "demo", Options::default())
            .await
            .unwrap();
        assert!(matches!(
            simulated.start("j1").await,
            Err(Error::Refused(_))
        ));
    }
}

#[tokio::test]
async fn external_job_scenario_is_busy_and_stops_with_a_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = scenario_app(dir.path(), "external_job = \"Someone else's part\"\n");
    let printer = demo_status(&app).await;
    assert_eq!(printer["state"], "printing");
    assert_eq!(printer["job_name"], "Someone else's part");
    let job = upload_job(&app).await.unwrap();
    let id = job["id"].as_str().unwrap();
    assert_ne!(
        try_challenge(&app, "start", Some(id)).await,
        StatusCode::CREATED
    );
    let token = dutchman_print::new_job_id().unwrap().repeat(2);
    let request = action("/api/v1/printers/demo/stop", Some(&token));
    assert_eq!(send(&app, request).await.0, StatusCode::FORBIDDEN);
    let request = confirmed(&app, "/api/v1/printers/demo/stop", &token).await;
    let stopped = accepted(&app, request, 200).await;
    assert_eq!(stopped["state"], "idle");
    assert!(stopped["job_name"].is_null());
    assert_eq!(demo_status(&app).await["state"], "idle");
}

#[tokio::test]
async fn fail_after_seconds_ends_the_job_as_failed_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let (app, clock) = scenario_app(dir.path(), "fail_after_seconds = 20\n");
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let token = dutchman_print::new_job_id().unwrap().repeat(2);
    let request = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token).await;
    accepted(&app, request, 200).await;
    clock.advance(10);
    let running = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(running["state"], "printing");
    clock.advance(10);
    let failed = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(failed["state"], "failed");
    assert!(failed["detail"].as_str().is_some());
    let rows = accepted(&app, get("/api/v1/history?outcome=failed"), 200).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["job_id"], id);
    // The bed still needs a check after a failure.
    assert_eq!(demo_status(&app).await["needs_clearing"], true);
}

#[tokio::test]
async fn new_history_keeps_the_filament_preset_and_reason_for_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let extra = "fail_after_seconds = 20\nfilament_profile = \"Synthetic PLA\"\n";
    let (app, clock) = scenario_app(dir.path(), extra);
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let token = dutchman_print::new_job_id().unwrap().repeat(2);
    let request = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token).await;
    accepted(&app, request, 200).await;
    clock.advance(20);
    let failed = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
    assert_eq!(failed["state"], "failed");
    // The preset chosen with the upload counts, not the printer's own one.
    let rows = accepted(&app, get("/api/v1/history?outcome=failed"), 200).await;
    assert_eq!(rows[0]["statistics"]["material"], "PLA");
    assert_eq!(
        rows[0]["statistics"]["reason"],
        "The simulated printer failed the job."
    );
    // No slicer ran, so none is claimed.
    assert!(rows[0]["statistics"]["slicer"].is_null());
    let report = accepted(&app, get("/api/v1/statistics?by=material"), 200).await;
    assert_eq!(report["groups"][0]["key"], "PLA");
    assert_eq!(report["groups"][0]["totals"]["failed"], 1);
    assert_eq!(
        report["findings"]["reasons"][0]["reason"],
        "The simulated printer failed the job."
    );
}

#[tokio::test]
async fn bed_sensor_scenario_needs_no_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let (app, clock) = scenario_app(dir.path(), "bed_sensor = true\n");
    assert_eq!(demo_status(&app).await["needs_clearing"], false);
    // No clear acknowledgement before the start.
    let job = upload_job(&app).await.unwrap();
    let id = job["id"].as_str().unwrap();
    let token = dutchman_print::new_job_id().unwrap().repeat(2);
    let request = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token).await;
    accepted(&app, request, 200).await;
    assert_eq!(demo_status(&app).await["state"], "printing");
    clock.advance(3600);
    let printer = demo_status(&app).await;
    assert_eq!(printer["state"], "idle");
    assert_eq!(printer["needs_clearing"], false);
}

#[test]
fn scenario_settings_are_validated() {
    for extra in [
        "fault = \"melted\"\n",
        "external_job = \"\"\n",
        "fail_after_seconds = 0\n",
        "offline = true\nfault = \"error\"\n",
        "fault = \"error\"\nexternal_job = \"x\"\n",
    ] {
        let error = Config::from_text(&format!("{CONFIG}{extra}"), None)
            .err()
            .unwrap();
        assert!(error.contains("demo"), "{extra}: {error}");
    }
    let real = "[backend]\nkind = \"printers\"\n[[printers]]\nid = \"demo\"\nname = \"D\"\nmodel = \"M\"\nkind = \"octoprint\"\noffline = true\n";
    assert!(Config::from_text(real, None)
        .err()
        .unwrap()
        .contains("only with the simulated backend"));
}

#[tokio::test]
async fn service_job_traversal_is_refused_at_request_and_restore_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("input.3mf"), b"must remain untouched").unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(&root, clock.clone()));
    for job in [
        "../outside",
        "..\\outside",
        "/outside",
        "C:\\outside",
        "",
        "saved.json",
    ] {
        let response = send(
            &app,
            queue_json("/api/v1/queue", json!({"job":job,"target":"any"})),
        )
        .await;
        assert_eq!(response.0, StatusCode::BAD_REQUEST, "{job}");
        assert!(dutchman_print::job_dir(&root, job).is_err());
    }
    for route in [
        "/api/v1/jobs/..%2Foutside",
        "/api/v1/jobs/..%2Foutside/preview.png",
    ] {
        assert_eq!(send(&app, get(route)).await.0, StatusCode::NOT_FOUND);
    }
    drop(app);
    let valid = "0123456789abcdef0123456789abcdef";
    for field in ["id", "job", "prepared"] {
        let mut entry = json!({"id":valid,"job":valid,"target":"any","profile":null,
            "kind":null,"reason":null,"prepared":null,"attempted":false});
        entry[field] = json!("../outside");
        std::fs::write(
            root.join("queue.json"),
            serde_json::to_vec(&vec![entry]).unwrap(),
        )
        .unwrap();
        let app = router(simulation(clock.clone()), settings(&root, clock.clone()));
        assert_eq!(
            send(&app, get("/api/v1/queue")).await.0,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{field}"
        );
    }
    std::fs::remove_file(root.join("queue.json")).unwrap();
    // Expiry must refuse hostile restored ids before attempting recursive removal.
    std::fs::write(
        root.join("saved.json"),
        br#"{"../outside":{"created":{"secs":0,"nanos":0},"preview":null,"options":{}}}"#,
    )
    .unwrap();
    clock.advance(7200);
    let app = router(simulation(clock.clone()), settings(&root, clock));
    assert_eq!(
        send(&app, get("/api/v1/jobs/0123456789abcdef0123456789abcdef"))
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        std::fs::read(outside.join("input.3mf")).unwrap(),
        b"must remain untouched"
    );
}

#[tokio::test]
async fn service_preview_ignores_paths_in_restored_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let id = "0123456789abcdef0123456789abcdef";
    let job_dir = dutchman_print::job_dir(&root, id).unwrap();
    std::fs::create_dir_all(&job_dir).unwrap();
    let outside = dir.path().join("private.png");
    std::fs::write(&outside, b"private data").unwrap();
    let expected = b"\x89PNG\r\n\x1a\nsynthetic preview";
    std::fs::write(job_dir.join("preview.png"), expected).unwrap();
    let state = json!({id: {"created":{"secs":0,"nanos":0},"preview":outside,"options":{}}});
    std::fs::write(root.join("saved.json"), serde_json::to_vec(&state).unwrap()).unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(&root, clock));
    let response = app
        .oneshot(get(&format!("/api/v1/jobs/{id}/preview.png")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        expected
    );
}

#[tokio::test]
async fn checklist_simulated_redacts_and_saves_both_reads() {
    let backend = simulation(Arc::new(TestClock::default()));
    let dir = tempfile::tempdir().unwrap();
    let report = dutchman_print::check::read(backend.as_ref(), "demo", Some(dir.path()))
        .await
        .unwrap();
    assert!(report.stable_state);
    assert_eq!(report.reads.len(), 2);
    for step in 1..=2 {
        let value: Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(format!("demo-{step}.json"))).unwrap(),
        )
        .unwrap();
        assert!(value.get("job_path").is_none());
        assert_eq!(value["state"], "idle");
    }
    assert!(
        dutchman_print::check::read(backend.as_ref(), "../demo", Some(dir.path()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn checklist_route_reports_during_a_job_and_refuses_unknown_printers() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let report = accepted(&app, get("/api/v1/printers/demo/check"), 200).await;
    assert_eq!(report["printer"], "demo");
    assert_eq!(report["budget_ms"], 4000);
    assert_eq!(report["stable_state"], true);
    assert!(report["estimate_present"].is_null() && report["estimate"].is_null());
    let reads = report["reads"].as_array().unwrap();
    assert_eq!(reads.len(), 2);
    for (read, step) in reads.iter().zip(1..) {
        assert_eq!(read["step"], step);
        assert!(read["elapsed_ms"].is_u64());
        assert_eq!(read["within_budget"], true);
        assert_eq!(read["status"]["id"], "demo");
        assert_eq!(read["status"]["state"], "idle");
    }

    let job = ready(&app).await;
    let path = format!("/api/v1/jobs/{}/start", job["id"].as_str().unwrap());
    let token = dutchman_print::new_job_id().unwrap().repeat(2);
    let request = confirmed(&app, &path, &token).await;
    accepted(&app, request, 200).await;
    let report = accepted(&app, get("/api/v1/printers/demo/check"), 200).await;
    for read in report["reads"].as_array().unwrap() {
        assert_eq!(read["status"]["state"], "printing");
        for private in ["job_id", "job_name", "job_path"] {
            assert!(read["status"].get(private).is_none());
        }
    }
    let path = format!("/api/v1/jobs/{}", job["id"].as_str().unwrap());
    assert_eq!(accepted(&app, get(&path), 200).await["state"], "printing");

    for id in ["missing", "not.an.id"] {
        let path = format!("/api/v1/printers/{id}/check");
        let problem = accepted(&app, get(&path), 404).await;
        assert!(problem["error"].as_str().is_some_and(|e| !e.is_empty()));
    }
}

#[test]
fn checklist_cli_prepares_without_starting() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let result = cli(
        &path,
        &[
            "check",
            "demo",
            "--prepare",
            input.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["estimate_present"], true);
    assert_eq!(report["reads"][0]["status"]["state"], "idle");
    assert!(!dir.path().join("data/cli-jobs.json").exists());
}

#[test]
fn cli_external_stop_requires_confirmation_and_reports_idle() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(
        dir.path(),
        &format!("{CONFIG}external_job = \"Synthetic external part\"\n"),
    );
    let refused = cli(&path, &["stop", "demo"]);
    assert!(!refused.status.success());
    assert_eq!(String::from_utf8_lossy(&refused.stderr), "dutchman-print: This action needs confirmation on a terminal. Use --yes to confirm on the command line.\n");
    let listed = cli(&path, &["printers", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout).unwrap()[0]["state"],
        "printing"
    );
    let stopped = cli(&path, &["stop", "demo", "--yes"]);
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stopped.stdout).unwrap()["state"],
        "idle"
    );
}

#[test]
fn cli_preparation_refuses_missing_wrong_and_oversized_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    let input = dir.path().join("part.3mf");
    let wrong = dir.path().join("part.stl");
    for (file, message) in [
        (&wrong, "STL files need a slicer. Set backend.slice = true and a slicer in the configuration, or choose a .3mf file."),
        (&input, "Cannot read the 3MF file."),
    ] {
        let out = cli(
            &path,
            &[
                "print",
                file.to_str().unwrap(),
                "--printer",
                "demo",
                "--json",
            ],
        );
        assert!(!out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("dutchman-print: {message}\n")
        );
    }
    let file = std::fs::File::create(&input).unwrap();
    file.set_len(dutchman_print::StorageConfig::default().max_upload + 1)
        .unwrap();
    let out = cli(
        &path,
        &["check", "demo", "--prepare", input.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "dutchman-print: The 3MF file is too big.\n"
    );
    assert!(std::fs::read_dir(dir.path().join("data"))
        .unwrap()
        .all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("job-")));
}

async fn exact_problem(app: &Router, request: Request<Body>, status: u16, message: &str) {
    assert_eq!(
        accepted(app, request, status).await,
        json!({"error":message})
    );
}

#[tokio::test]
async fn queue_write_failures_restore_membership_and_order() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let first = queue_add(&app, "any").await;
    let second = queue_add(&app, "any").await;
    let before = accepted(&app, get("/api/v1/queue"), 200).await;
    std::fs::remove_file(dir.path().join("queue.json")).unwrap();
    std::fs::create_dir(dir.path().join("queue.json")).unwrap();
    let message = "Cannot keep the job files. Check the private data folder.";
    exact_problem(
        &app,
        Request::delete(format!("/api/v1/queue/{}", first["id"].as_str().unwrap()))
            .body(Body::empty())
            .unwrap(),
        500,
        message,
    )
    .await;
    exact_problem(
        &app,
        queue_json(
            &format!("/api/v1/queue/{}/move", second["id"].as_str().unwrap()),
            json!({"position":0}),
        ),
        500,
        message,
    )
    .await;
    let job = accepted(
        &app,
        upload(&[("part.3mf", &model())], &[("printer", "demo")]),
        201,
    )
    .await;
    exact_problem(
        &app,
        queue_json("/api/v1/queue", json!({"job":job["id"],"target":"any"})),
        500,
        message,
    )
    .await;
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, before);
}

#[tokio::test]
async fn queue_capacity_restore_and_field_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let id = "0123456789abcdef0123456789abcdef";
    let entry = json!({"id":id,"job":id,"target":"any","profile":null,"kind":null,"reason":null,"prepared":null,"attempted":false});
    for count in [5001, 5000] {
        std::fs::write(
            dir.path().join("queue.json"),
            serde_json::to_vec(&vec![entry.clone(); count]).unwrap(),
        )
        .unwrap();
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        if count == 5001 {
            exact_problem(
                &app,
                get("/api/v1/queue"),
                500,
                "Cannot read queue.json. Check the private data folder and restore a valid backup.",
            )
            .await;
        } else {
            exact_problem(
                &app,
                queue_json("/api/v1/queue", json!({"job":id,"target":"any"})),
                503,
                "The queue is full. Remove entries first.",
            )
            .await;
            assert_eq!(
                accepted(&app, get("/api/v1/queue"), 200)
                    .await
                    .as_array()
                    .unwrap()
                    .len(),
                5000
            );
        }
    }
    std::fs::remove_file(dir.path().join("queue.json")).unwrap();
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    for (field, value) in [
        ("target", "".to_owned()),
        ("profile", "a".repeat(257)),
        ("kind", "bad\nkind".to_owned()),
    ] {
        let mut input = json!({"job":id,"target":"any"});
        input[field] = json!(value);
        exact_problem(
            &app,
            queue_json("/api/v1/queue", input),
            400,
            "Use nonempty queue fields of at most 256 plain text bytes.",
        )
        .await;
    }
    for request in [
        Request::delete("/api/v1/queue/missing")
            .body(Body::empty())
            .unwrap(),
        queue_json("/api/v1/queue/missing/move", json!({"position":0})),
    ] {
        exact_problem(
            &app,
            request,
            404,
            "Queue entry not found. List the queue again.",
        )
        .await;
    }
    let entry = queue_add(&app, "any").await;
    exact_problem(
        &app,
        queue_json(
            &format!("/api/v1/queue/{}/move", entry["id"].as_str().unwrap()),
            json!({"position":1}),
        ),
        400,
        "Use a zero-based position inside the queue.",
    )
    .await;
}

// Count commands at the backend boundary, including commands that would fail.
struct HeaderBackend {
    failure: Option<&'static str>,
    inner: Arc<Simulated>,
    actions: AtomicU64,
}
impl HeaderBackend {
    fn action_error(&self) -> Option<dutchman_print::backend::Error> {
        use dutchman_print::backend::Error;
        const MESSAGE: &str = "No command left the backend. Read fresh status and confirm again.";
        match self.failure {
            Some("not_sent") => Some(Error::NotSent(MESSAGE.into())),
            Some("refused") => Some(Error::Refused(MESSAGE.into())),
            Some("failed") => Some(Error::Failed(MESSAGE.into())),
            _ => None,
        }
    }
}
impl Backend for HeaderBackend {
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(printer)
    }
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        self.inner.prepare(id, path, printer, options)
    }
    fn start<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        if self.failure == Some("not_sent_start")
            || (self.failure == Some("not_sent_first_start")
                && self.actions.fetch_add(1, Ordering::SeqCst) == 0)
        {
            return Box::pin(async {
                Err(dutchman_print::backend::Error::NotSent(
                    "No command left the backend. Read fresh status and confirm again.".into(),
                ))
            });
        }
        if self.failure != Some("not_sent_first_start") {
            self.actions.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.start(id)
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.action_error() {
            return Box::pin(async move { Err(error) });
        }
        self.inner.cancel(id)
    }
    fn pause<'a>(
        &'a self,
        printer: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.action_error() {
            return Box::pin(async move { Err(error) });
        }
        self.inner.pause(printer)
    }
    fn resume<'a>(
        &'a self,
        printer: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.action_error() {
            return Box::pin(async move { Err(error) });
        }
        self.inner.resume(printer)
    }
    forward_job!(job);
    fn clear<'a>(&'a self, printer: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.clear(printer)
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.action_error() {
            return Box::pin(async move { Err(error) });
        }
        self.inner.stop(printer, identity, name, path)
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}

#[tokio::test]
async fn confirmation_headers_refuse_every_action_without_consuming_challenge_and_allow_stop() {
    for act in ["start", "cancel", "pause", "resume", "stop", "clear"] {
        for location in ["query", "body", "both"] {
            for case in [
                "missing",
                "empty",
                "short",
                "long",
                "nonhex",
                "uppercase",
                "repeated",
                "nonascii",
                "duplicate_id",
            ] {
                // Duplicate ids are tested with a valid header; malformed headers take precedence.
                if case == "duplicate_id" && location != "both" {
                    continue;
                }
                let dir = tempfile::tempdir().unwrap();
                let clock = Arc::new(TestClock::default());
                let backend = Arc::new(HeaderBackend {
                    failure: None,
                    inner: simulation(clock.clone()),
                    actions: AtomicU64::new(0),
                });
                let app = router(backend.clone(), settings(dir.path(), clock));
                let job = ready(&app).await;
                let id = job["id"].as_str().unwrap();
                let start = format!("/api/v1/jobs/{id}/start");
                let token = || dutchman_print::new_job_id().unwrap().repeat(2);
                if matches!(act, "cancel" | "pause" | "resume" | "stop") {
                    accepted(&app, confirmed(&app, &start, &token()).await, 200).await;
                }
                if act == "resume" {
                    accepted(
                        &app,
                        confirmed(&app, "/api/v1/printers/demo/pause", &token()).await,
                        200,
                    )
                    .await;
                }
                let path = if matches!(act, "start" | "cancel") {
                    format!("/api/v1/jobs/{id}/{act}")
                } else {
                    format!("/api/v1/printers/demo/{act}")
                };
                let c = challenge(&app, act, matches!(act, "start" | "cancel").then_some(id)).await;
                let cid = c["id"].as_str().unwrap();
                let valid = token();
                let uri = if location == "body" {
                    path.clone()
                } else {
                    format!("{path}?confirmation={cid}")
                };
                let body = if location == "query" {
                    String::new()
                } else {
                    json!({"confirmation":cid}).to_string()
                };
                let mut request = Request::post(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap();
                let value = match case {
                    "missing" => None,
                    "empty" => Some(Vec::new()),
                    "short" => Some(vec![b'a'; 63]),
                    "long" => Some(vec![b'a'; 65]),
                    "nonhex" => Some(vec![b'g'; 64]),
                    "uppercase" => Some(vec![b'A'; 64]),
                    "nonascii" => Some(vec![0x80; 64]),
                    _ => Some(valid.as_bytes().to_vec()),
                };
                if let Some(value) = value {
                    request.headers_mut().append(
                        "Plugin-Confirmation",
                        axum::http::HeaderValue::from_bytes(&value).unwrap(),
                    );
                }
                if case == "repeated" {
                    request
                        .headers_mut()
                        .append("Plugin-Confirmation", valid.parse().unwrap());
                }
                let before = backend.actions.load(Ordering::SeqCst);
                let printers = accepted(&app, get("/api/v1/printers"), 200).await;
                let job_before = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
                let (status, message) = if case == "duplicate_id" {
                    (400, "Send confirmation once.")
                } else {
                    (403, "This action needs confirmation in SolidCraft (or --yes on the command line).")
                };
                exact_problem(&app, request, status, message).await;
                assert_eq!(
                    backend.actions.load(Ordering::SeqCst),
                    before,
                    "{act}/{location}/{case}"
                );
                assert_eq!(accepted(&app, get("/api/v1/printers"), 200).await, printers);
                assert_eq!(
                    accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await,
                    job_before
                );
                // Retry the same challenge and token with a single valid header and id.
                let retry = if location == "body" {
                    Request::post(&path)
                        .header("Plugin-Confirmation", &valid)
                        .header("content-type", "application/json")
                        .body(Body::from(json!({"confirmation":cid}).to_string()))
                        .unwrap()
                } else {
                    action(&format!("{path}?confirmation={cid}"), Some(&valid))
                };
                assert_eq!(
                    send(&app, retry).await.0.as_u16(),
                    if act == "clear" { 204 } else { 200 },
                    "{act}/{location}/{case}"
                );
                assert_eq!(backend.actions.load(Ordering::SeqCst), before + 1);
                // Always exercise a fresh Stop against a live execution after recovery.
                if matches!(act, "cancel" | "stop" | "clear") {
                    let next = ready(&app).await;
                    let next_start = format!("/api/v1/jobs/{}/start", next["id"].as_str().unwrap());
                    accepted(&app, confirmed(&app, &next_start, &token()).await, 200).await;
                }
                let stopped = accepted(
                    &app,
                    confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
                    200,
                )
                .await;
                assert_eq!(stopped["state"], "idle");
            }
        }
    }
}

#[tokio::test]
async fn confirmation_parser_refuses_ambiguous_or_oversized_requests_without_action() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let token = "a".repeat(64);
    for (suffix, body, message) in [
        ("?unknown=x", "".to_owned(), "Use a confirmation id."),
        ("", "{".to_owned(), "Use a confirmation id in JSON."),
        (
            "?confirmation=x",
            "{\"confirmation\":\"y\"}".to_owned(),
            "Send confirmation once.",
        ),
        ("", "x".repeat(4097), "Use a small confirmation body."),
    ] {
        exact_problem(
            &app,
            Request::post(format!("/api/v1/printers/demo/clear{suffix}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("Plugin-Confirmation", &token)
                .body(Body::from(body))
                .unwrap(),
            400,
            message,
        )
        .await;
    }
    let message = "This action needs confirmation in SolidCraft (or --yes on the command line).";
    for value in ["A".repeat(64), "g".repeat(64), "a".repeat(63)] {
        exact_problem(
            &app,
            Request::post("/api/v1/printers/demo/clear")
                .header("Plugin-Confirmation", value)
                .body(Body::empty())
                .unwrap(),
            403,
            message,
        )
        .await;
    }
    exact_problem(
        &app,
        Request::post("/api/v1/printers/demo/clear")
            .header("Plugin-Confirmation", &token)
            .header("Plugin-Confirmation", &token)
            .body(Body::empty())
            .unwrap(),
        403,
        message,
    )
    .await;
    assert_eq!(
        accepted(&app, get("/api/v1/printers"), 200).await[0]["needs_clearing"],
        true
    );
}

#[tokio::test]
async fn restored_preview_missing_and_oversized_files_are_private_errors() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let id = "0123456789abcdef0123456789abcdef";
    std::fs::write(
        dir.path().join("saved.json"),
        serde_json::to_vec(
            &json!({id:{"created":{"secs":0,"nanos":0},"preview":"preview.png","options":{}}}),
        )
        .unwrap(),
    )
    .unwrap();
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let path = format!("/api/v1/jobs/{id}/preview.png");
    exact_problem(
        &app,
        get(&path),
        500,
        "Cannot keep the job files. Check the private data folder.",
    )
    .await;
    let job_dir = dutchman_print::job_dir(dir.path(), id).unwrap();
    std::fs::create_dir_all(&job_dir).unwrap();
    std::fs::File::create(job_dir.join("preview.png"))
        .unwrap()
        .set_len((16 << 20) + 1)
        .unwrap();
    exact_problem(
        &app,
        get(&path),
        500,
        "Cannot keep the job files. Check the private data folder.",
    )
    .await;
}

#[tokio::test]
async fn queue_unreviewed_dispatch_persists_reason_without_starting() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let entry = queue_add(&app, "any").await;
    let id = entry["id"].as_str().unwrap();
    let message = "Request a queue confirmation before dispatch.";
    exact_problem(
        &app,
        Request::post(format!("/api/v1/queue/{id}/dispatch"))
            .header("Plugin-Confirmation", "a".repeat(64))
            .body(Body::empty())
            .unwrap(),
        409,
        message,
    )
    .await;
    let entries = accepted(&app, get("/api/v1/queue"), 200).await;
    assert_eq!(entries[0]["reason"], message);
    assert_eq!(entries[0]["attempted"], false);
    assert!(entries[0]["prepared"].is_null());
    assert_eq!(
        accepted(
            &app,
            get(&format!("/api/v1/jobs/{}", entry["job"].as_str().unwrap())),
            200
        )
        .await["state"],
        "ready"
    );
    drop(app);
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, entries);
}

#[tokio::test]
async fn unreadable_and_malformed_service_state_fails_closed() {
    for filename in ["queue.json", "saved.json"] {
        for directory in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(filename);
            if directory {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, b"{invalid").unwrap();
            }
            let clock = Arc::new(TestClock::default());
            let app = router(simulation(clock.clone()), settings(dir.path(), clock));
            exact_problem(
                &app,
                get("/api/v1/queue"),
                500,
                &format!("Cannot read {filename}. Check the private data folder and restore a valid backup."),
            )
            .await;
            // A failed initialization is retried, rather than accepting empty state.
            std::fs::remove_dir_all(&path)
                .or_else(|_| std::fs::remove_file(&path))
                .unwrap();
            assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, json!([]));
        }
    }
}

#[tokio::test]
async fn simultaneous_simulated_starts_send_exactly_one_command() {
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reviewed.3mf");
        std::fs::write(&path, model()).unwrap();
        let config = CONFIG.replace("demo", "test");
        let raw = Arc::new(concurrent::HeldSimulation {
            inner: Simulated::new(
                toml::from_str(&config).unwrap(),
                Arc::new(TestClock::default()),
            )
            .unwrap(),
            hold: AtomicBool::new(false),
            commands: std::sync::atomic::AtomicUsize::new(0),
        });
        let b = dutchman_print::safety::Safety::new(raw.clone());
        b.prepare("one", &path, "test", Options::default())
            .await
            .unwrap();
        b.clear("test").await.unwrap();
        let before = raw.commands.load(Ordering::SeqCst);
        raw.hold.store(true, Ordering::SeqCst);
        concurrent::two_starts(&b).await;
        assert_eq!(raw.commands.load(Ordering::SeqCst), before + 1);
    }
}

#[tokio::test]
async fn simultaneous_simulated_queue_dispatch_sends_exactly_one_command() {
    let config = CONFIG.replace("demo", "test");
    let raw = Arc::new(concurrent::HeldSimulation {
        inner: Simulated::new(
            toml::from_str(&config).unwrap(),
            Arc::new(TestClock::default()),
        )
        .unwrap(),
        hold: AtomicBool::new(true),
        commands: std::sync::atomic::AtomicUsize::new(0),
    });
    concurrent::queue_pair(raw.clone(), &model()).await;
    assert_eq!(raw.commands.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn queue_edits_restart_after_every_step_without_start() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let mut expected = Vec::<Value>::new();
    // Every add uploads the same synthetic model as a distinct prepared job.
    for count in 0..4 {
        let backend = Arc::new(QueueBackend {
            inner: Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap(),
            starts: AtomicU64::new(0),
            fail: false,
            start_gate: None,
        });
        let app = router(backend.clone(), settings(dir.path(), clock.clone()));
        assert_eq!(
            accepted(&app, get("/api/v1/queue"), 200).await,
            json!(expected)
        );
        if count < 3 {
            let entry = queue_add(&app, "demo").await;
            assert!(expected.iter().all(|old| old["job"] != entry["job"]));
            expected.push(entry);
        }
        if expected.len() == 1 {
            let id = expected[0]["id"].as_str().unwrap();
            accepted(
                &app,
                queue_json(&format!("/api/v1/queue/{id}/move"), json!({"position":0})),
                200,
            )
            .await;
            exact_problem(
                &app,
                queue_json(&format!("/api/v1/queue/{id}/move"), json!({"position":1})),
                400,
                "Use a zero-based position inside the queue.",
            )
            .await;
        }
        assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
    }
    // Include moves to both ends, a no-op, and removal down to an empty queue.
    for position in [0, 2, 1, 1] {
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        let entry = expected.remove(1);
        let id = entry["id"].as_str().unwrap();
        accepted(
            &app,
            queue_json(
                &format!("/api/v1/queue/{id}/move"),
                json!({"position":position}),
            ),
            200,
        )
        .await;
        expected.insert(position, entry);
        assert_eq!(
            accepted(&app, get("/api/v1/queue"), 200).await,
            json!(expected)
        );
    }
    while let Some(entry) = expected.pop() {
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        let id = entry["id"].as_str().unwrap();
        assert_eq!(
            send(
                &app,
                Request::delete(format!("/api/v1/queue/{id}"))
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        exact_problem(
            &app,
            Request::delete(format!("/api/v1/queue/{id}"))
                .body(Body::empty())
                .unwrap(),
            404,
            "Queue entry not found. List the queue again.",
        )
        .await;
        assert_eq!(
            accepted(&app, get("/api/v1/queue"), 200).await,
            json!(expected)
        );
    }
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, json!([]));
}

#[tokio::test]
async fn queue_concurrent_client_edits_are_serialized_and_durable() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let first = queue_add(&app, "any").await;
    let second = queue_add(&app, "any").await;
    let third = queue_add(&app, "any").await;
    let first_id = first["id"].as_str().unwrap();
    let third_id = third["id"].as_str().unwrap();
    let (removed, moved) = tokio::join!(
        send(
            &app,
            Request::delete(format!("/api/v1/queue/{first_id}"))
                .body(Body::empty())
                .unwrap()
        ),
        send(
            &app,
            queue_json(
                &format!("/api/v1/queue/{third_id}/move"),
                json!({"position":0})
            )
        )
    );
    assert_eq!(removed.0, StatusCode::NO_CONTENT);
    assert_eq!(moved.0, StatusCode::OK);
    let expected = json!([third, second]);
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, expected);
    drop(app);
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, expected);
}

#[tokio::test]
async fn queue_removed_printer_keeps_entry_and_refuses_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let entry = queue_add(&app, "demo").await;
    drop(app);
    let config = CONFIG.replace("id = \"demo\"", "id = \"replacement\"");
    let backend =
        Arc::new(Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap());
    let app = router(backend, settings(dir.path(), clock));
    assert_eq!(
        accepted(&app, get("/api/v1/queue"), 200).await,
        json!([entry.clone()])
    );
    let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
    assert_eq!(
        proposals[0]["reason"],
        "No compatible idle printer with a cleared bed is available."
    );
    let id = entry["id"].as_str().unwrap();
    exact_problem(
        &app,
        queue_json(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"replacement"}),
        ),
        409,
        "Choose this entry's current proposed printer and confirm again.",
    )
    .await;
}

#[tokio::test]
async fn queue_source_changes_and_deletion_preserve_uploaded_snapshot_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let source = dir.path().join("original.3mf");
    let bytes = model();
    std::fs::write(&source, &bytes).unwrap();
    let app = router(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    let mut entries = Vec::new();
    for _ in 0..2 {
        let job = accepted(
            &app,
            upload(
                &[("original.3mf", &std::fs::read(&source).unwrap())],
                &[("printer", "demo")],
            ),
            201,
        )
        .await;
        entries.push(
            accepted(
                &app,
                queue_json("/api/v1/queue", json!({"job":job["id"],"target":"demo"})),
                201,
            )
            .await,
        );
    }
    assert_ne!(entries[0]["job"], entries[1]["job"]);
    drop(app);
    for deleted in [false, true] {
        if deleted {
            // Test-local source deletion; the service's uploaded copies remain intact.
            std::fs::remove_file(&source).unwrap();
        } else {
            std::fs::write(&source, b"changed after upload").unwrap();
        }
        let backend = Arc::new(QueueBackend {
            inner: Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap(),
            starts: AtomicU64::new(0),
            fail: false,
            start_gate: None,
        });
        let app = router(backend.clone(), settings(dir.path(), clock.clone()));
        assert_eq!(
            accepted(&app, get("/api/v1/queue"), 200).await,
            json!(entries)
        );
        for entry in &entries {
            let job = entry["job"].as_str().unwrap();
            assert_eq!(
                std::fs::read(dir.path().join(job).join("input.3mf")).unwrap(),
                bytes
            );
            assert_eq!(
                accepted(&app, get(&format!("/api/v1/jobs/{job}")), 200).await["state"],
                "ready"
            );
        }
        assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
    }
}

// Exercise both public readers of the same saved journal. No printer is contacted.
#[tokio::test]
async fn history_cli_api_totals_across_clock_changes_and_removed_printers() {
    let dir = tempfile::tempdir().unwrap();
    let path = private_config(dir.path(), CONFIG);
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let records = [
        // Midnight: 23:50 -> 00:10 is 20 minutes.
        json!({"printer":"demo","printer_kind":"simulated","job_id":"midnight",
            "outcome":"done","started_at":"2026-10-31T23:50:00Z",
            "ended_at":"2026-11-01T00:10:00Z","duration_seconds":1200}),
        // Cancelled before Start: no optional fields, and no running time.
        json!({"printer":"demo","printer_kind":"simulated","outcome":"cancelled",
            "ended_at":"2026-11-01T00:20:00Z"}),
        // US fall-back: 01:50 EDT -> 01:10 EST is 20 minutes, not -40.
        // This printer has since been removed from the active configuration.
        json!({"printer":"retired","printer_kind":"simulated","job_id":"dst",
            "outcome":"failed","started_at":"2026-11-01T01:50:00-04:00",
            "ended_at":"2026-11-01T01:10:00-05:00","duration_seconds":1200}),
        json!({"printer":"retired","printer_kind":"simulated","job_id":"uncertain",
            "outcome":"unresolved_after_restart","started_at":"2026-11-01T06:20:00Z",
            "ended_at":"2026-11-01T06:30:00Z"}),
        // Wall clock went backwards. Use the recorded duration, not subtraction;
        // the last appended record is also not the latest finish timestamp.
        json!({"printer":"demo","printer_kind":"simulated","job_id":"backwards",
            "outcome":"done","started_at":"2026-11-01T06:40:00Z",
            "ended_at":"2026-11-01T00:05:00Z","duration_seconds":60}),
    ];
    let totals = |jobs, done, failed, cancelled, unresolved, ran, timed, seconds, average, last| {
        json!({"jobs":jobs,"done":done,"failed":failed,"cancelled":cancelled,
            "stopped":0,"ended":0,"unresolved_after_restart":unresolved,"ran":ran,
            "success_rate": if ran == 0 { None } else { Some(done as f64 / ran as f64) },
            "timed_jobs":timed,"total_seconds":seconds,"average_seconds":average,
            "last_finished_at":last,"bed_clears":0,
            "estimated_filament_g":null,"filament_jobs":0})
    };
    let empty = totals(0, 0, 0, 0, 0, 0, 0, 0, None, None);
    let one = totals(
        1,
        1,
        0,
        0,
        0,
        1,
        1,
        1200,
        Some(1200.0),
        Some("2026-11-01T00:10:00Z"),
    );
    // 1200 + 1200 + 60 = 2460 seconds over three timed jobs; mean 820.
    // Four ran (the cancellation did not); two succeeded: 2/4 = 0.5.
    let all = totals(
        5,
        2,
        1,
        1,
        1,
        4,
        3,
        2460,
        Some(820.0),
        Some("2026-11-01T06:30:00Z"),
    );
    let demo = totals(
        3,
        2,
        0,
        1,
        0,
        2,
        2,
        1260,
        Some(630.0),
        Some("2026-11-01T00:20:00Z"),
    );
    let retired = totals(
        2,
        0,
        1,
        0,
        1,
        2,
        1,
        1200,
        Some(1200.0),
        Some("2026-11-01T06:30:00Z"),
    );
    let failed = totals(
        1,
        0,
        1,
        0,
        0,
        1,
        1,
        1200,
        Some(1200.0),
        Some("2026-11-01T01:10:00-05:00"),
    );
    for (count, filter, expected_total, expected_printers, indices) in [
        (0, vec![], empty, vec![], vec![]),
        (1, vec![], one.clone(), vec![("demo", one)], vec![0]),
        (
            5,
            vec![],
            all,
            vec![("demo", demo), ("retired", retired.clone())],
            vec![4, 3, 2, 1, 0],
        ),
        (
            5,
            vec![("printer", "retired")],
            retired,
            vec![(
                "retired",
                totals(
                    2,
                    0,
                    1,
                    0,
                    1,
                    2,
                    1,
                    1200,
                    Some(1200.0),
                    Some("2026-11-01T06:30:00Z"),
                ),
            )],
            vec![3, 2],
        ),
        // Compare instants across offsets, including the inclusive boundary.
        (
            5,
            vec![("since", "2026-11-01T06:10:00Z"), ("printer", "retired")],
            totals(
                2,
                0,
                1,
                0,
                1,
                2,
                1,
                1200,
                Some(1200.0),
                Some("2026-11-01T06:30:00Z"),
            ),
            vec![(
                "retired",
                totals(
                    2,
                    0,
                    1,
                    0,
                    1,
                    2,
                    1,
                    1200,
                    Some(1200.0),
                    Some("2026-11-01T06:30:00Z"),
                ),
            )],
            vec![3, 2],
        ),
        (
            3,
            vec![("since", "2026-11-01T06:10:00Z")],
            failed.clone(),
            vec![("retired", failed)],
            vec![2],
        ),
    ] {
        let journal = records
            .iter()
            .take(count)
            .map(|r| format!("{r}\n"))
            .collect::<String>();
        std::fs::write(data.join("history.jsonl"), journal).unwrap();
        let clock = Arc::new(TestClock::default());
        let app = router(simulation(clock.clone()), settings(&data, clock));
        for summary in [false, true] {
            let mut args = vec!["history", "--json"];
            if summary {
                args.push("--summary");
            }
            for (key, value) in &filter {
                args.push(match *key {
                    "printer" => "--printer",
                    _ => "--since",
                });
                args.push(value);
            }
            let output = cli(&path, &args);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let cli_value: Value = serde_json::from_slice(&output.stdout).unwrap();
            let query = filter
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&");
            let route = if summary {
                "/api/v1/history/summary"
            } else {
                "/api/v1/history"
            };
            let api_value = accepted(&app, get(&format!("{route}?{query}")), 200).await;
            assert_eq!(
                cli_value, api_value,
                "count={count}, query={query}, summary={summary}"
            );
            if summary {
                assert_eq!(api_value["total"], expected_total);
                let printers: Vec<Value> = expected_printers
                    .iter()
                    .map(|(id, t)| {
                        let mut row = t.clone();
                        row["printer"] = json!(id);
                        row
                    })
                    .collect();
                assert_eq!(api_value["printers"], json!(printers));
            } else {
                // Saved optional fields may be absent; both readers emit nulls.
                let expected: Vec<Value> = indices
                    .iter()
                    .map(|i| {
                        let record: dutchman_print::history::Record =
                            serde_json::from_value(records[*i].clone()).unwrap();
                        serde_json::to_value(record).unwrap()
                    })
                    .collect();
                assert_eq!(api_value, json!(expected));
            }
        }
    }
}

// Inject failures at the backend reply boundary, before the API checkpoints.
struct DiskBackend {
    inner: Arc<Simulated>,
    fault: PathBuf,
    armed: AtomicBool,
}
impl DiskBackend {
    fn fail_save(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            std::fs::create_dir(&self.fault).unwrap();
        }
    }
}
impl Backend for DiskBackend {
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(printer)
    }
    fn restore_jobs<'a>(&'a self, path: &'a Path) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.restore_jobs(path)
    }
    fn persist_jobs<'a>(&'a self, path: &'a Path) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.persist_jobs(path)
    }
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        input: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        Box::pin(async move {
            let result = self.inner.prepare(id, input, printer, options).await;
            self.fail_save();
            result
        })
    }
    fn start<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            let result = self.inner.start(id).await;
            self.fail_save();
            result
        })
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            let result = self.inner.cancel(id).await;
            self.fail_save();
            result
        })
    }
    fn pause<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            let result = self.inner.pause(id).await;
            self.fail_save();
            result
        })
    }
    fn resume<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            let result = self.inner.resume(id).await;
            self.fail_save();
            result
        })
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        Box::pin(async move {
            let result = self.inner.stop(printer, identity, name, path).await;
            self.fail_save();
            result
        })
    }
    fn job<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.job(id)
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}

#[tokio::test]
async fn blocked_temporary_files_preserve_controls_and_recover_without_restart() {
    for during in [false, true] {
        for operation in [
            "prepare", "start", "pause", "resume", "cancel", "stop", "queue",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(TestClock::default());
            let inner = simulation(clock.clone());
            let fault = dir.path().join(if operation == "queue" {
                "queue.new"
            } else {
                "saved.new"
            });
            let backend = Arc::new(DiskBackend {
                inner: inner.clone(),
                fault: fault.clone(),
                armed: AtomicBool::new(false),
            });
            let app = router(backend.clone(), settings(dir.path(), clock));
            let job = ready(&app).await;
            let id = job["id"].as_str().unwrap();
            let token = || dutchman_print::new_job_id().unwrap().repeat(2);
            if matches!(operation, "pause" | "resume" | "cancel" | "stop") {
                accepted(
                    &app,
                    confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                    200,
                )
                .await;
            }
            if operation == "resume" {
                accepted(
                    &app,
                    confirmed(&app, "/api/v1/printers/demo/pause", &token()).await,
                    200,
                )
                .await;
            }
            let request = match operation {
                "prepare" => upload(&[("part.3mf", &model())], &[("printer", "demo")]),
                "queue" => queue_json("/api/v1/queue", json!({"job":id,"target":"any"})),
                "start" | "cancel" => {
                    confirmed(&app, &format!("/api/v1/jobs/{id}/{operation}"), &token()).await
                }
                _ => {
                    confirmed(
                        &app,
                        &format!("/api/v1/printers/demo/{operation}"),
                        &token(),
                    )
                    .await
                }
            };
            if during && operation != "queue" {
                backend.armed.store(true, Ordering::SeqCst);
            } else {
                std::fs::create_dir(&fault).unwrap();
            }
            exact_problem(
                &app,
                request,
                500,
                match operation {
                    "start" => "Start was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                    "pause" => "Pause was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                    "resume" => "Resume was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                    "cancel" => "Cancel was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                    "stop" => "Stop was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                    _ => "Cannot keep the job files. Check the private data folder.",
                },
            )
            .await;
            // Check the machine independently of the failed HTTP checkpoint.
            let expected = match operation {
                "start" | "resume" => JobState::Printing,
                "pause" => JobState::Paused,
                "cancel" | "stop" => JobState::Cancelled,
                _ => JobState::Ready,
            };
            assert_eq!(
                inner.job(id).await.unwrap().state,
                expected,
                "{operation}, during={during}"
            );
            if matches!(expected, JobState::Printing | JobState::Paused) {
                exact_problem(
                    &app,
                    confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
                    500,
                    "Stop was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
                )
                .await;
                assert_eq!(inner.job(id).await.unwrap().state, JobState::Cancelled);
            }
            if operation == "queue" {
                assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, json!([]));
            }
            std::fs::remove_dir(&fault).unwrap();
            // No router/backend replacement: a fresh prepare and cancel can save again.
            let recovered = ready(&app).await;
            accepted(
                &app,
                confirmed(
                    &app,
                    &format!("/api/v1/jobs/{}/cancel", recovered["id"].as_str().unwrap()),
                    &token(),
                )
                .await,
                200,
            )
            .await;
        }
    }
}

#[tokio::test]
async fn blocked_start_attempt_is_refused_before_backend_and_stop_remains_available() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let inner = simulation(clock.clone());
    let app = router(inner.clone(), settings(dir.path(), clock));
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    let fault = dir.path().join("safety.new");
    std::fs::create_dir(&fault).unwrap();
    // The refusal wins over the failed checkpoint; Start never ran.
    exact_problem(
        &app,
        confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
        503,
        "Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space.",
    )
    .await;
    assert_eq!(inner.job(id).await.unwrap().state, JobState::Ready);
    exact_problem(
        &app,
        confirmed(&app, &format!("/api/v1/jobs/{id}/cancel"), &token()).await,
        500,
        "Cancel was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
    )
    .await;
    assert_eq!(inner.job(id).await.unwrap().state, JobState::Cancelled);
    std::fs::remove_dir(&fault).unwrap();
    let recovered = ready(&app).await;
    accepted(
        &app,
        confirmed(
            &app,
            &format!("/api/v1/jobs/{}/start", recovered["id"].as_str().unwrap()),
            &token(),
        )
        .await,
        200,
    )
    .await;
    accepted(
        &app,
        confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
        200,
    )
    .await;
}

#[tokio::test]
async fn history_write_failure_does_not_block_cancel_or_stop_and_retries_in_process() {
    for stop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let inner = simulation(clock.clone());
        let app = router(inner.clone(), settings(dir.path(), clock));
        let job = ready(&app).await;
        let id = job["id"].as_str().unwrap();
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        accepted(
            &app,
            confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
            200,
        )
        .await;
        // Reading the history waits for the write of the cleared bed.
        accepted(&app, get("/api/v1/history"), 200).await;
        let history = dir.path().join("history.jsonl");
        let backup = dir.path().join("history.backup");
        std::fs::rename(&history, &backup).unwrap();
        std::fs::create_dir(&history).unwrap();
        let path = if stop {
            "/api/v1/printers/demo/stop".to_owned()
        } else {
            format!("/api/v1/jobs/{id}/cancel")
        };
        accepted(&app, confirmed(&app, &path, &token()).await, 200).await;
        assert_eq!(inner.job(id).await.unwrap().state, JobState::Cancelled);
        exact_problem(&app, get("/api/v1/history"), 500, "Cannot store print history in history.jsonl. Check permissions, available space and file contents in the private data folder.").await;
        std::fs::remove_dir(&history).unwrap();
        std::fs::rename(&backup, &history).unwrap();
        let outcome = if stop { "stopped" } else { "cancelled" };
        let rows = accepted(
            &app,
            get(&format!("/api/v1/history?outcome={outcome}")),
            200,
        )
        .await;
        assert!(rows
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["job_id"] == id));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn readonly_safety_store_refuses_start_but_forwards_cancel_and_stop() {
    use std::os::unix::fs::PermissionsExt as _;
    for stop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("state");
        std::fs::create_dir(&store).unwrap();
        let permissions = std::fs::metadata(&store).unwrap().permissions();
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
        let bypasses_modes = std::fs::write(store.join("probe"), b"").is_ok();
        std::fs::set_permissions(&store, permissions.clone()).unwrap();
        if bypasses_modes {
            return;
        } // Includes root; folder modes cannot inject a failure.
        let inner = simulation(Arc::new(TestClock::default()));
        let safety = dutchman_print::safety::Safety::new(inner.clone())
            .with_store(store.join("safety.json"));
        let input = dir.path().join("part.3mf");
        std::fs::write(&input, model()).unwrap();
        safety.printers().await.unwrap();
        safety.clear("demo").await.unwrap();
        safety
            .prepare("job", &input, "demo", Options::default())
            .await
            .unwrap();
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
        let prepared = safety
            .prepare("other", &input, "demo", Options::default())
            .await;
        let save = safety.save(&store.join("safety.json")).await;
        let refused = safety.start("job").await;
        // Restore permissions before assertions so a failed assertion leaves a removable fixture.
        std::fs::set_permissions(&store, permissions.clone()).unwrap();
        prepared.unwrap();
        assert_eq!(save.unwrap_err(), "Cannot save safety state.");
        assert_eq!(
            refused.unwrap_err().to_string(),
            "Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space."
        );
        assert_eq!(inner.job("job").await.unwrap().state, JobState::Ready);
        safety.printers().await.unwrap();
        safety.clear("demo").await.unwrap();
        safety.start("job").await.unwrap();
        let live = inner.printer("demo").await.unwrap();
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
        let paused = safety.pause("demo").await;
        let resumed = safety.resume("demo").await;
        if stop {
            let _ = safety
                .stop(
                    "demo",
                    live.job_id.as_deref().unwrap(),
                    live.job_name.as_deref().unwrap(),
                    None,
                )
                .await;
        } else {
            let _ = safety.cancel("job").await;
        }
        std::fs::set_permissions(&store, permissions).unwrap();
        assert_eq!(paused.unwrap().state, JobState::Paused);
        assert_eq!(resumed.unwrap().state, JobState::Printing);
        assert_eq!(inner.job("job").await.unwrap().state, JobState::Cancelled);
        safety.save(&store.join("safety.json")).await.unwrap();
    }
}

/// The file only matters to a Start. Someone who cleans up the data folder during a print must
/// still be able to end that print.
#[tokio::test]
async fn cancel_goes_out_when_the_prepared_file_changed_or_is_gone() {
    // The file is damaged before the question, or between the question and the answer.
    for before_question in [true, false] {
        for deleted in [true, false] {
            for started in [true, false] {
                let case = format!("{before_question}, {deleted}, {started}");
                let dir = tempfile::tempdir().unwrap();
                let clock = Arc::new(TestClock::default());
                let inner = simulation(clock.clone());
                let app = router(inner.clone(), settings(dir.path(), clock));
                let token = || dutchman_print::new_job_id().unwrap().repeat(2);
                let job = ready(&app).await;
                let id = job["id"].as_str().unwrap();
                if started {
                    let path = format!("/api/v1/jobs/{id}/start");
                    let start = confirmed(&app, &path, &token()).await;
                    accepted(&app, start, 200).await;
                }
                let file = dir.path().join(id).join("input.3mf");
                let damage = || {
                    if deleted {
                        std::fs::remove_file(&file).unwrap();
                    } else {
                        std::fs::write(&file, b"changed").unwrap();
                    }
                };
                if before_question {
                    damage();
                }
                let c = challenge(&app, "cancel", Some(id)).await;
                if !before_question {
                    damage();
                }
                let path = format!(
                    "/api/v1/jobs/{id}/cancel?confirmation={}",
                    c["id"].as_str().unwrap()
                );
                let reply = accepted(&app, action(&path, Some(&token())), 200).await;
                assert_eq!(reply["state"], "cancelled", "{case}");
                assert_eq!(
                    inner.job(id).await.unwrap().state,
                    JobState::Cancelled,
                    "{case}"
                );
            }
        }
    }
}
/// The same damage still refuses a Start before anything is sent.
#[tokio::test]
async fn start_is_refused_when_the_prepared_file_changed_or_is_gone() {
    for deleted in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let inner = simulation(clock.clone());
        let app = router(inner.clone(), settings(dir.path(), clock));
        let job = ready(&app).await;
        let id = job["id"].as_str().unwrap();
        let c = challenge(&app, "start", Some(id)).await;
        let file = dir.path().join(id).join("input.3mf");
        if deleted {
            std::fs::remove_file(&file).unwrap();
        } else {
            std::fs::write(&file, b"changed").unwrap();
        }
        let path = format!(
            "/api/v1/jobs/{id}/start?confirmation={}",
            c["id"].as_str().unwrap()
        );
        let token = dutchman_print::new_job_id().unwrap().repeat(2);
        let (status, _, _) = send(&app, action(&path, Some(&token))).await;
        assert!(status.is_client_error(), "{deleted}: {status}");
        assert_eq!(inner.job(id).await.unwrap().state, JobState::Ready);
    }
}

#[tokio::test]
async fn stop_and_cancel_go_out_when_confirmations_cannot_be_saved() {
    for act in ["stop", "cancel"] {
        for everything_blocked in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(TestClock::default());
            let inner = simulation(clock.clone());
            let app = router(inner.clone(), settings(dir.path(), clock));
            let token = || dutchman_print::new_job_id().unwrap().repeat(2);
            let job = ready(&app).await;
            let id = job["id"].as_str().unwrap();
            accepted(
                &app,
                confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                200,
            )
            .await;
            // A directory in the way of each temporary file makes every save fail.
            let blocked: &[&str] = if everything_blocked {
                &["confirmations.new", "safety.new", "saved.new"]
            } else {
                &["confirmations.new"]
            };
            for name in blocked {
                std::fs::create_dir(dir.path().join(name)).unwrap();
            }
            // Other controls still need a saved confirmation.
            let pause = Request::post("/api/v1/confirmations")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"action":"pause","printer":"demo"}).to_string(),
                ))
                .unwrap();
            exact_problem(&app, pause, 503, "Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space.").await;
            assert_eq!(inner.job(id).await.unwrap().state, JobState::Printing);

            let path = if act == "stop" {
                "/api/v1/printers/demo/stop".to_owned()
            } else {
                format!("/api/v1/jobs/{id}/cancel")
            };
            let c = challenge(&app, act, (act == "cancel").then_some(id)).await;
            let path = format!("{path}?confirmation={}", c["id"].as_str().unwrap());
            let (status, _, _) = send(&app, action(&path, Some(&token()))).await;
            // The reply may report that the job files were not kept, but the job has stopped.
            assert_eq!(status.as_u16(), if everything_blocked { 500 } else { 200 });
            assert_eq!(inner.job(id).await.unwrap().state, JobState::Cancelled);
            // Still single-use, although the use could not be saved.
            let (status, _, body) = send(&app, action(&path, Some(&token()))).await;
            assert!(status.is_client_error());
            assert!(String::from_utf8_lossy(&body)
                .contains("This confirmation is no longer available. Ask for a new confirmation."));
        }
    }
}

#[tokio::test]
async fn clock_jumps_retain_active_files_and_allow_fresh_stop() {
    for (initial, jumped, paused) in [(7200, 3600, false), (7200, 93600, true), (0, 0, false)] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        clock.0.store(initial, Ordering::SeqCst);
        let mut config = settings(dir.path(), clock.clone());
        // Exercise expiry even before the simulator's short print completes.
        config.storage.keep = Duration::ZERO;
        let app = router(simulation(clock.clone()), config);
        let job = ready(&app).await;
        let id = job["id"].as_str().unwrap();
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        let start = format!("/api/v1/jobs/{id}/start");
        accepted(&app, confirmed(&app, &start, &token()).await, 200).await;
        if paused {
            accepted(
                &app,
                confirmed(&app, "/api/v1/printers/demo/pause", &token()).await,
                200,
            )
            .await;
        }
        clock.0.store(jumped, Ordering::SeqCst);
        let current = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
        assert_eq!(current["state"], if paused { "paused" } else { "printing" });
        assert!(dir.path().join(id).join("input.3mf").is_file());
        let stopped = accepted(
            &app,
            confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
            200,
        )
        .await;
        assert_eq!(stopped["state"], "idle");
        assert_eq!(stopped["needs_clearing"], true);
        let history = accepted(&app, get("/api/v1/history"), 200).await;
        let record = history
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_id"] == id && r["outcome"] == "stopped")
            .unwrap();
        assert!(
            record["duration_seconds"].is_null() || record["duration_seconds"].as_u64().is_some()
        );
    }
}

#[tokio::test]
async fn queue_start_names_the_sent_action_when_saving_fails() {
    for file in ["saved.new", "queue.new"] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let inner = simulation(clock.clone());
        let fault = dir.path().join(file);
        let backend = Arc::new(DiskBackend {
            inner: inner.clone(),
            fault: fault.clone(),
            armed: AtomicBool::new(false),
        });
        let app = router(backend.clone(), settings(dir.path(), clock.clone()));
        let entry = queue_add(&app, "any").await;
        let id = entry["id"].as_str().unwrap();
        queue_clear(&app, "demo").await;
        let c = accepted(
            &app,
            queue_json(
                &format!("/api/v1/queue/{id}/confirmations"),
                json!({"printer":"demo"}),
            ),
            201,
        )
        .await;
        // Saving starts to fail only once the printer has accepted Start.
        backend.armed.store(true, Ordering::SeqCst);
        exact_problem(
            &app,
            queue_dispatch(id, &c),
            500,
            "Start was sent. Cannot keep the job files. Check the private data folder and the printer's status.",
        )
        .await;
        let live = inner.printer("demo").await.unwrap();
        assert_eq!(live.state, PrinterState::Printing);
        std::fs::remove_dir(&fault).unwrap();
        // The started job has left the queue, so it cannot be started again.
        assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, json!([]));
        assert_eq!(
            send(&app, queue_dispatch(id, &c)).await.0,
            StatusCode::NOT_FOUND
        );
        drop(app);
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        let queue = accepted(&app, get("/api/v1/queue"), 200).await;
        if file == "queue.new" {
            assert_eq!(queue.as_array().unwrap().len(), 1);
            assert_eq!(queue[0]["id"], entry["id"]);
            assert_eq!(queue[0]["attempted"], true);
            exact_problem(&app, queue_dispatch(id, &c), 409,
                "Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically.").await;
        } else {
            assert_eq!(queue, json!([]));
            assert_eq!(
                send(&app, queue_dispatch(id, &c)).await.0,
                StatusCode::NOT_FOUND
            );
        }
        let stopped = accepted(
            &app,
            confirmed(
                &app,
                "/api/v1/printers/demo/stop",
                &dutchman_print::new_job_id().unwrap().repeat(2),
            )
            .await,
            200,
        )
        .await;
        assert_eq!(stopped["state"], "idle");
        assert_eq!(stopped["needs_clearing"], true);
    }
}

fn odd_names() -> Vec<String> {
    vec![
        "two words",
        "quote\" and 'apostrophe'",
        "part 🛠",
        "مرحبا بالعالم",
        "--leading-dash",
        ".",
        "..",
        "CON",
        "NUL",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(["x".repeat(255)])
    .collect()
}

#[tokio::test]
async fn odd_job_and_printer_names_preserve_live_stop_and_history() {
    for name in odd_names() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let mut config: Config = toml::from_str(CONFIG).unwrap();
        config.printers[0].name = name.clone();
        let backend = Arc::new(Simulated::new(config, clock.clone()).unwrap());
        let app = router(backend, settings(dir.path(), clock));
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        let clear = confirmed(&app, "/api/v1/printers/demo/clear", &token()).await;
        assert_eq!(send(&app, clear).await.0, StatusCode::NO_CONTENT);
        let filename =
            format!("part{}.3mf", name.chars().take(247).collect::<String>()).replace('"', "%22");
        let job = accepted(
            &app,
            upload(
                &[(&filename, &model())],
                &[("printer", "demo"), ("name", &name)],
            ),
            201,
        )
        .await;
        assert_eq!(job["name"], name);
        let id = job["id"].as_str().unwrap();
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            model()
        );
        accepted(
            &app,
            confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
            200,
        )
        .await;
        let printers = accepted(&app, get("/api/v1/printers"), 200).await;
        assert_eq!(printers[0]["name"], name);
        assert_eq!(printers[0]["job_name"], name);
        assert_eq!(
            send(&app, action("/api/v1/printers/demo/stop", None))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let c = challenge(&app, "stop", None).await;
        assert!(c["summary"].as_str().unwrap().contains(&name));
        let path = format!(
            "/api/v1/printers/demo/stop?confirmation={}",
            c["id"].as_str().unwrap()
        );
        let stopped = accepted(&app, action(&path, Some(&token())), 200).await;
        assert_eq!(stopped["state"], "idle");
        assert_eq!(stopped["needs_clearing"], true);
        let job = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
        assert_eq!(job["state"], "cancelled");
        let rows = accepted(&app, get("/api/v1/history?outcome=stopped"), 200).await;
        assert_eq!(rows[0]["job_name"], name);
        assert!(rows[0]["file_name"].as_str().unwrap().ends_with(".3mf"));
        assert!(dir.path().join(id).join("input.3mf").is_file());
    }
}

#[tokio::test]
async fn newline_metadata_keeps_existing_refusals_and_leaves_no_job_folder() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let (status, _, body) = send(
        &app,
        upload(
            &[("part.3mf", &model())],
            &[("printer", "demo"), ("name", "first\nsecond")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("Use nonempty plain text job fields."));
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e| e
        .unwrap()
        .file_type()
        .unwrap()
        .is_dir()));
    let text = CONFIG.replace("Demo printer", "first\\nsecond");
    assert_eq!(
        Config::load(&private_config(dir.path(), &text))
            .err()
            .unwrap(),
        "Give each printer a plain name of at most 256 bytes."
    );
}

#[test]
fn odd_file_names_prepare_and_round_trip_cli_history() {
    for name in odd_names().into_iter().chain(["first\nsecond".into()]) {
        // Native Windows files cannot contain quotes or reserved device names.
        // Those names are covered as upload metadata above.
        if cfg!(windows)
            && (name.contains('"') || name == "CON" || name == "NUL" || name.contains('\n'))
        {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = private_config(dir.path(), CONFIG);
        let filename = format!("{}.3mf", name.chars().take(251).collect::<String>());
        let input = dir.path().join(&filename);
        std::fs::write(&input, model()).unwrap();
        let result = cli(
            &path,
            &[
                "print",
                input.to_str().unwrap(),
                "--printer",
                "demo",
                "--json",
            ],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let job: Value = serde_json::from_slice(&result.stdout).unwrap();
        let id = job["id"].as_str().unwrap();
        assert!(cli(&path, &["cancel", id, "--yes"]).status.success());
        let rows = cli(&path, &["history", "--json"]);
        assert!(rows.status.success(), "case {name:?}");
        let rows: Value = serde_json::from_slice(&rows.stdout).unwrap();
        assert!(rows[0]["file_name"].as_str().unwrap().ends_with(".3mf"));
        let text = cli(&path, &["history"]);
        assert!(text.status.success());
        assert!(
            String::from_utf8_lossy(&text.stdout).contains(rows[0]["job_name"].as_str().unwrap())
        );
    }
}

// Each input gets a distinct synthetic preview, making cross-job copies visible.
struct IsolationBackend {
    inner: Arc<Simulated>,
}
impl Backend for IsolationBackend {
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        Box::pin(async move {
            let mut estimate = self.inner.prepare(id, path, printer, options).await?;
            let mut preview = b"\x89PNG\r\n\x1a\n".to_vec();
            preview.extend(std::fs::read(path).unwrap());
            let source = path.with_extension("png");
            std::fs::write(&source, preview).unwrap();
            estimate.preview = Some(source);
            Ok(estimate)
        })
    }
    forward_job!(start);
    forward_job!(cancel);
    forward_job!(pause);
    forward_job!(resume);
    forward_job!(job);
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
    fn clear<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.clear(id)
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        self.inner.stop(printer, identity, name, path)
    }
}

type IsolationChunk = Result<bytes::Bytes, std::io::Error>;

// Notify only after the handler consumed a chunk and requested the next one.
fn held_isolation_upload() -> (
    Request<Body>,
    tokio::sync::mpsc::Sender<IsolationChunk>,
    Arc<tokio::sync::Notify>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<IsolationChunk>(2);
    let waiting = Arc::new(tokio::sync::Notify::new());
    let stream = futures_util::stream::unfold(
        (rx, false, waiting.clone()),
        |(mut rx, consumed, waiting)| async move {
            if consumed {
                waiting.notify_one();
            }
            rx.recv().await.map(|chunk| (chunk, (rx, true, waiting)))
        },
    );
    let request = Request::post("/api/v1/jobs")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from_stream(stream))
        .unwrap();
    (request, tx, waiting)
}

async fn isolation_case(different: bool) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(
        Arc::new(IsolationBackend {
            inner: simulation(clock.clone()),
        }),
        settings(dir.path(), clock),
    );
    let live = ready(&app).await;
    // Each confirmed action needs a token of its own.
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    let live_id = live["id"].as_str().unwrap();
    accepted(
        &app,
        confirmed(&app, &format!("/api/v1/jobs/{live_id}/start"), &token()).await,
        200,
    )
    .await;
    let first = model();
    let second = if different {
        zip(&[("3D/demo.model", b"<model different='yes'/>")])
    } else {
        first.clone()
    };
    let mut uploads = Vec::new();
    for content in [&first, &second] {
        let bytes = form(&[("same.3mf", content)], &[("printer", "demo")]);
        let middle = bytes.len() / 2;
        let (request, tx, waiting) = held_isolation_upload();
        let cloned = app.clone();
        let task = tokio::spawn(async move { accepted(&cloned, request, 201).await });
        tx.send(Ok(bytes::Bytes::copy_from_slice(&bytes[..middle])))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(60), waiting.notified())
            .await
            .unwrap();
        uploads.push((tx, bytes[middle..].to_vec(), task));
    }
    // Neither upload can complete before this Stop returns.
    let stopped = tokio::time::timeout(Duration::from_secs(60), async {
        accepted(
            &app,
            confirmed(&app, "/api/v1/printers/demo/stop", &token()).await,
            200,
        )
        .await
    })
    .await
    .unwrap();
    assert_eq!(stopped["state"], "idle");
    let mut jobs = Vec::new();
    for (tx, rest, task) in uploads {
        tx.send(Ok(bytes::Bytes::from(rest))).await.unwrap();
        drop(tx);
        jobs.push(
            tokio::time::timeout(Duration::from_secs(60), task)
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let a = jobs[0]["id"].as_str().unwrap();
    let b = jobs[1]["id"].as_str().unwrap();
    assert_ne!(a, b);
    for (id, content) in [(a, &first), (b, &second)] {
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            *content
        );
        let mut expected = b"\x89PNG\r\n\x1a\n".to_vec();
        expected.extend(content);
        let (status, _, preview) = send(&app, get(&format!("/api/v1/jobs/{id}/preview.png"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(preview, expected);
        assert_eq!(
            std::fs::read(dir.path().join(id).join("preview.png")).unwrap(),
            expected
        );
    }
    let before = accepted(&app, get(&format!("/api/v1/jobs/{b}")), 200).await;
    let clear = confirmed(&app, "/api/v1/printers/demo/clear", &token()).await;
    assert_eq!(send(&app, clear).await.0, StatusCode::NO_CONTENT);
    let started = accepted(
        &app,
        confirmed(&app, &format!("/api/v1/jobs/{a}/start"), &token()).await,
        200,
    )
    .await;
    assert_eq!(started["state"], "printing");
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{b}")), 200).await,
        before
    );
    assert_eq!(
        accepted(&app, get(&format!("/api/v1/jobs/{live_id}")), 200).await["state"],
        "cancelled"
    );
    for (id, content) in [(a, &first), (b, &second)] {
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            *content
        );
        let mut expected = b"\x89PNG\r\n\x1a\n".to_vec();
        expected.extend(content);
        assert_eq!(
            send(&app, get(&format!("/api/v1/jobs/{id}/preview.png")))
                .await
                .2,
            expected
        );
    }
}

#[tokio::test]
async fn simultaneous_identical_uploads_remain_separate_and_allow_stop() {
    isolation_case(false).await;
}

#[tokio::test]
async fn simultaneous_same_name_different_uploads_remain_separate_and_allow_stop() {
    isolation_case(true).await;
}

/// Names in a data folder, without the short-lived file a background save renames into place.
fn settled_names(dir: &std::path::Path) -> std::collections::BTreeSet<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| std::path::Path::new(name).extension() != Some("new".as_ref()))
        .collect()
}

#[tokio::test]
async fn disconnected_half_upload_leaves_no_job_or_folder() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let existing = ready(&app).await;
    let before = settled_names(dir.path());
    let bytes = form(&[("same.3mf", &model())], &[("printer", "demo")]);
    let (request, tx, waiting) = held_isolation_upload();
    let cloned = app.clone();
    let task = tokio::spawn(async move { send(&cloned, request).await });
    tx.send(Ok(bytes::Bytes::copy_from_slice(&bytes[..bytes.len() / 2])))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(60), waiting.notified())
        .await
        .unwrap();
    let during: Vec<_> = settled_names(dir.path())
        .into_iter()
        // A background save can add its own file meanwhile; a job is a folder.
        .filter(|name| !before.contains(name) && dir.path().join(name).is_dir())
        .collect();
    assert_eq!(during.len(), 1);
    let abandoned = during[0].to_str().unwrap();
    tx.send(Err(std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "synthetic disconnect",
    )))
    .await
    .unwrap();
    drop(tx);
    let (status, _, _) = tokio::time::timeout(Duration::from_secs(60), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!dir.path().join(abandoned).exists());
    let saved: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("saved.json")).unwrap()).unwrap();
    assert!(saved.get(abandoned).is_none());
    assert_eq!(saved.as_object().unwrap().len(), 1);

    assert_eq!(
        send(&app, get(&format!("/api/v1/jobs/{abandoned}")))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let after = settled_names(dir.path());
    assert!(before.is_subset(&after), "{after:?}");
    for added in after.difference(&before) {
        // Only the service's own state files may be new.
        assert!(
            [".json", "history.jsonl", "history.lock"]
                .iter()
                .any(|own| added.to_str().unwrap().ends_with(own))
                && dir.path().join(added).is_file(),
            "{added:?}"
        );
    }
    assert_eq!(
        accepted(
            &app,
            get(&format!(
                "/api/v1/jobs/{}",
                existing["id"].as_str().unwrap()
            )),
            200
        )
        .await,
        existing
    );
}

// Keep a reader available during unwinding so Tokio's blocking FIFO open can
// finish even when a deadline assertion fails.
#[cfg(unix)]
struct StalledSave(PathBuf);
#[cfg(unix)]
impl StalledSave {
    fn new(path: PathBuf) -> Self {
        assert!(Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        Self(path)
    }
}
#[cfg(unix)]
impl Drop for StalledSave {
    fn drop(&mut self) {
        // Release the waiting save, then remove the file so a later save cannot stall on it.
        let open = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.0);
        let _ = std::fs::remove_file(&self.0);
        drop(open);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_saves_do_not_delay_stop_or_cancel() {
    for act in ["stop", "cancel"] {
        for file in ["confirmations.new", "safety.new", "saved.new"] {
            for before_issue in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let clock = Arc::new(TestClock::default());
                let inner = simulation(clock.clone());
                let app = router(inner.clone(), settings(dir.path(), clock));
                let token = || dutchman_print::new_job_id().unwrap().repeat(2);
                let job = ready(&app).await;
                let id = job["id"].as_str().unwrap();
                accepted(
                    &app,
                    confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                    200,
                )
                .await;
                let early = if before_issue {
                    Some(StalledSave::new(dir.path().join(file)))
                } else {
                    None
                };
                let c = tokio::time::timeout(
                    Duration::from_secs(4),
                    challenge(&app, act, (act == "cancel").then_some(id)),
                )
                .await
                .unwrap();
                let late = if before_issue {
                    None
                } else {
                    Some(StalledSave::new(dir.path().join(file)))
                };
                // Confirmation saving is best effort. Force the later checkpoint
                // to report its existing, explicit save error too.
                if file == "confirmations.new" {
                    std::fs::create_dir(dir.path().join("safety.new")).unwrap();
                }
                let route = if act == "stop" {
                    "/api/v1/printers/demo/stop".to_owned()
                } else {
                    format!("/api/v1/jobs/{id}/cancel")
                };
                let path = format!("{route}?confirmation={}", c["id"].as_str().unwrap());
                let reply = tokio::time::timeout(
                    Duration::from_secs(4),
                    send(&app, action(&path, Some(&token()))),
                )
                .await;
                assert_eq!(
                    inner.job(id).await.unwrap().state,
                    JobState::Cancelled,
                    "{act}: {file}"
                );
                let (status, _, body) = reply.unwrap();
                assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
                let name = if act == "stop" { "Stop" } else { "Cancel" };
                assert!(String::from_utf8_lossy(&body)
                    .contains(&format!("{name} was sent. Cannot keep the job files.")));
                let (status, _, body) = tokio::time::timeout(
                    Duration::from_secs(4),
                    send(&app, action(&path, Some(&token()))),
                )
                .await
                .unwrap();
                assert!(status.is_client_error());
                assert!(String::from_utf8_lossy(&body).contains(
                    "This confirmation is no longer available. Ask for a new confirmation."
                ));
                drop(late);
                drop(early);
            }
        }
    }
}

// Another action's stuck save holds the confirmation list, but only for a short time.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_actions_stuck_save_does_not_block_stop() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let inner = simulation(clock.clone());
    let app = router(inner.clone(), settings(dir.path(), clock));
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap().to_owned();
    let start = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await;
    accepted(&app, start, 200).await;
    let stuck = StalledSave::new(dir.path().join("confirmations.new"));
    let pause = tokio::spawn({
        let app = app.clone();
        async move {
            let request = Request::post("/api/v1/confirmations")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"action":"pause","printer":"demo"}).to_string(),
                ))
                .unwrap();
            send(&app, request).await.0
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!pause.is_finished(), "Pause must still be waiting to save");
    tokio::time::timeout(Duration::from_secs(20), async {
        let stop = confirmed(&app, "/api/v1/printers/demo/stop", &token()).await;
        send(&app, stop).await;
    })
    .await
    .unwrap();
    assert_eq!(inner.job(&id).await.unwrap().state, JobState::Cancelled);
    assert_eq!(pause.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    drop(stuck);
}

// Seed distinct, valid entries without preparing thousands of synthetic jobs.
fn seed_full_queue(dir: &Path) -> String {
    let entries: Vec<Value> = (0..5000)
        .map(|n| {
            let id = format!("{n:032x}");
            json!({"id":id,"job":id,"target":"any","profile":null,"kind":null,
                "reason":null,"prepared":null,"attempted":false})
        })
        .collect();
    std::fs::write(
        dir.join("queue.json"),
        serde_json::to_vec(&entries).unwrap(),
    )
    .unwrap();
    entries[0]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn queue_removal_reopens_one_place_for_concurrent_adds() {
    let dir = tempfile::tempdir().unwrap();
    let removed = seed_full_queue(dir.path());
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let first = upload_job(&app).await.unwrap();
    let second = upload_job(&app).await.unwrap();
    let request =
        |job: &Value| queue_json("/api/v1/queue", json!({"job":job["id"],"target":"any"}));
    exact_problem(
        &app,
        request(&first),
        503,
        "The queue is full. Remove entries first.",
    )
    .await;
    let (status, _, _) = send(
        &app,
        Request::delete(format!("/api/v1/queue/{removed}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (a, b) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(send(&app, request(&first)), send(&app, request(&second)))
    })
    .await
    .unwrap();
    let mut statuses = [a.0.as_u16(), b.0.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [201, 503]);
    let (winner, loser) = if a.0 == StatusCode::CREATED {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let added: Value = serde_json::from_slice(&winner.2).unwrap();
    let problem: Value = serde_json::from_slice(&loser.2).unwrap();
    assert_eq!(problem["error"], "The queue is full. Remove entries first.");
    let entries = accepted(&app, get("/api/v1/queue"), 200).await;
    let entries = entries.as_array().unwrap();
    assert_eq!(entries.len(), 5000);
    assert!(!entries.iter().any(|e| e["id"] == removed));
    assert_eq!(
        entries.iter().filter(|e| e["job"] == added["job"]).count(),
        1
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("queue.json")).unwrap()).unwrap();
    assert_eq!(saved, json!(entries));
}

#[tokio::test]
async fn queue_at_capacity_allows_stop_and_cancel() {
    for action in ["stop", "cancel"] {
        let dir = tempfile::tempdir().unwrap();
        seed_full_queue(dir.path());
        let clock = Arc::new(TestClock::default());
        let app = router(simulation(clock.clone()), settings(dir.path(), clock));
        tokio::time::timeout(Duration::from_secs(60), async {
            let job = ready(&app).await;
            let id = job["id"].as_str().unwrap();
            let token = || dutchman_print::new_job_id().unwrap().repeat(2);
            accepted(
                &app,
                confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                200,
            )
            .await;
            let path = if action == "stop" {
                "/api/v1/printers/demo/stop".to_owned()
            } else {
                format!("/api/v1/jobs/{id}/cancel")
            };
            accepted(&app, confirmed(&app, &path, &token()).await, 200).await;
            let job = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
            assert_eq!(job["state"], "cancelled");
            assert_eq!(demo_status(&app).await["state"], "idle");
            assert_eq!(
                accepted(&app, get("/api/v1/queue"), 200)
                    .await
                    .as_array()
                    .unwrap()
                    .len(),
                5000
            );
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn windows_aliasing_metadata_keeps_separate_job_directories() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let names = ["Part", "part", "part.", "part ", "CON.", "NUL "];
    let mut ids = std::collections::BTreeMap::new();
    for name in names {
        let filename = format!("{name}.3mf");
        let job = accepted(
            &app,
            upload(
                &[(&filename, &model())],
                &[("printer", "demo"), ("name", name)],
            ),
            201,
        )
        .await;
        assert_eq!(job["name"], name);
        let id = job["id"].as_str().unwrap();
        assert!(ids.insert(id.to_ascii_lowercase(), name).is_none());
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            model()
        );
    }
    // Check earlier jobs after every upload, so an alias cannot silently replace one.
    for (id, name) in ids {
        let job = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
        assert_eq!(job["name"], name);
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            model()
        );
    }
}

#[tokio::test]
async fn upload_name_longer_than_native_component_is_only_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    for (length, kept) in [(196, 196), (197, 196), (251, 196), (1024, 196)] {
        let filename = format!("{}.3mf", "x".repeat(length));
        let job = accepted(
            &app,
            upload(&[(&filename, &model())], &[("printer", "demo")]),
            201,
        )
        .await;
        // The job takes its name from the file, shortened but still ending in .3mf.
        assert_eq!(job["name"], format!("{}.3mf", "x".repeat(kept)));
        let id = job["id"].as_str().unwrap();
        assert_eq!(
            std::fs::read(dir.path().join(id).join("input.3mf")).unwrap(),
            model()
        );
    }
}

// Written by hand, not by today's writer, which would hide a newly required field.
// Keep these as they are: people have files in this shape.
#[tokio::test]
async fn saved_shapes_open_without_dispatch_and_allow_stop() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let ids = [
        "11111111111111111111111111111111",
        "22222222222222222222222222222222",
    ];
    let duration = json!({"secs":0,"nanos":0});
    let mut jobs = json!({});
    let mut saved = json!({});
    for (id, state) in ids.iter().zip(["ready", "printing"]) {
        jobs[*id] = json!({
            "job":{"id":id,"printer":"demo","name":state,"state":state,
                "estimate":{"seconds":120},"progress":null,"seconds_left":null},
            "created":duration,"elapsed":duration,
            "since":if state == "printing" { duration.clone() } else { Value::Null }
        });
        saved[*id] = json!({"options":{"name":state},"created":duration,"preview":null});
    }
    let queue = json!([{"id":"33333333333333333333333333333333","job":ids[0],
        "target":"demo","profile":null,"kind":null,"reason":null,
        "prepared":null,"attempted":false}]);
    for (name, value) in [
        ("jobs.json", jobs),
        ("saved.json", saved),
        (
            "safety.json",
            json!({"reviews":{},"job_names":{},"terminal_seen":{},"observed":{}}),
        ),
        ("queue.json", queue.clone()),
        (
            "confirmations.json",
            json!({"challenges":{},"headers":{"old-used-header":60}}),
        ),
    ] {
        std::fs::write(dir.path().join(name), value.to_string()).unwrap();
    }
    let rows = ["done", "cancelled"].map(|outcome| {
        json!({
            "printer":"demo","printer_kind":"simulated","job_id":null,"job_name":"Old job",
            "file_name":"old.3mf","file_size":42,"source":"old.3mf","outcome":outcome,
            "started_at":null,"ended_at":"2026-01-01T00:00:00Z",
            "duration_seconds":null,"estimate":null
        })
    });
    std::fs::write(
        dir.path().join("history.jsonl"),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();

    // Open twice to check that loading itself preserves the saved records.
    for _ in 0..2 {
        let app = router(
            simulation(clock.clone()),
            settings(dir.path(), clock.clone()),
        );
        for (id, state) in ids.iter().zip(["ready", "printing"]) {
            let job = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
            assert_eq!(job["id"], *id);
            assert_eq!(job["state"], state);
        }
        assert_eq!(accepted(&app, get("/api/v1/queue"), 200).await, queue);
        let history = accepted(&app, get("/api/v1/history"), 200).await;
        for row in &rows {
            assert!(history.as_array().unwrap().contains(row));
        }
        assert_eq!(history.as_array().unwrap().len(), rows.len());
    }
    let app = router(simulation(clock.clone()), settings(dir.path(), clock));
    let stop = "/api/v1/printers/demo/stop";
    assert_eq!(
        send(&app, action(stop, None)).await.0,
        StatusCode::FORBIDDEN
    );
    let request = confirmed(&app, stop, &dutchman_print::new_job_id().unwrap().repeat(2)).await;
    accepted(&app, request, 200).await;
    let stopped = accepted(&app, get(&format!("/api/v1/jobs/{}", ids[1])), 200).await;
    assert_eq!(stopped["state"], "cancelled");
    let waiting = accepted(&app, get(&format!("/api/v1/jobs/{}", ids[0])), 200).await;
    assert_eq!(waiting["state"], "ready");
}

// A file Print cannot read must never keep someone from stopping a printer.
#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for name in [
        "jobs.json",
        "saved.json",
        "queue.json",
        "safety.json",
        "confirmations.json",
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), b"{damaged").unwrap();
        let clock = Arc::new(TestClock::default());
        let config = format!("{CONFIG}external_job = \"Part\"\n");
        let backend = Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap();
        let app = router(Arc::new(backend), settings(dir.path(), clock));
        let controls = demo_status(&app).await["controls"].clone();
        if name == "confirmations.json" {
            // Print itself started; only confirmations that must be saved are refused.
            assert!(controls.as_array().unwrap().contains(&json!("stop")));
        } else {
            assert_eq!(controls, json!(["stop"]), "{name}");
        }
        // Anything else is still refused.
        let clear = Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"action":"clear","printer":"demo"}).to_string(),
            ))
            .unwrap();
        assert!(!send(&app, clear).await.0.is_success(), "{name}");
        // Stop still needs its own confirmation, and each one works once.
        let stop = "/api/v1/printers/demo/stop";
        assert_eq!(
            send(&app, action(stop, None)).await.0,
            StatusCode::FORBIDDEN
        );
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        let c = challenge(&app, "stop", None).await;
        let path = format!("{stop}?confirmation={}", c["id"].as_str().unwrap());
        let stopped = accepted(&app, action(&path, Some(&token())), 200).await;
        assert_eq!(stopped["state"], "idle", "{name}");
        let (status, _, _) = send(&app, action(&path, Some(&token()))).await;
        assert!(status.is_client_error(), "{name}: {status}");
        assert_eq!(
            std::fs::read(dir.path().join(name)).unwrap(),
            b"{damaged",
            "{name}"
        );
    }
}

// Read the allowlist from the guide so a newly persisted path needs documentation.
fn documented_data_path(path: &str) -> bool {
    fn matches(pattern: &str, value: &str) -> bool {
        if let Some((prefix, suffix)) = pattern.split_once('*') {
            value.strip_prefix(prefix).is_some_and(|rest| {
                (0..=rest.len()).any(|i| {
                    rest.is_char_boundary(i)
                        && !rest[..i].contains('/')
                        && matches(suffix, &rest[i..])
                })
            })
        } else {
            pattern == value
        }
    }
    let guide = include_str!("../../../docs/print.md");
    let table = guide.split("| Data-folder file").nth(1).unwrap();
    table
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .any(|line| {
            line.split('|')
                .nth(1)
                .unwrap()
                .split('`')
                .enumerate()
                .any(|(i, pattern)| i % 2 == 1 && matches(pattern, path))
        })
}

fn assert_documented_data_files(root: &Path) -> Vec<String> {
    fn visit(root: &Path, dir: &Path, files: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                assert!(
                    documented_data_path(&relative),
                    "Undocumented data file: {relative}"
                );
                files.push(relative);
            }
        }
    }
    let mut files = Vec::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn inventory_patterns_reject_unknown_files_and_cover_recovery_and_scratch() {
    for path in [
        "stop-abc.json",
        "stop-abc.new",
        "history-pending.damaged.json",
        "simulation-123.printers.history-pending.damaged.json",
        "simulation-123.printers.lock",
        "simulation-123.safety.new",
        "abc/check/check.zip",
        "abc/dutchman-machine.json",
    ] {
        assert!(
            documented_data_path(path),
            "Missing documented pattern: {path}"
        );
    }
    for path in [
        "unexpected.json",
        "abc/unexpected.json",
        "abc/nested/input.3mf",
    ] {
        assert!(
            !documented_data_path(path),
            "Overbroad documented pattern: {path}"
        );
    }
}

#[tokio::test]
async fn synthetic_lifecycle_writes_only_documented_data_files() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let (app, safety) = dutchman_print::router_with_shutdown(
        simulation(clock.clone()),
        settings(dir.path(), clock.clone()),
    );
    for action in ["stop", "cancel"] {
        let job = ready(&app).await;
        let id = job["id"].as_str().unwrap();
        let start = format!("/api/v1/jobs/{id}/start");
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        accepted(&app, confirmed(&app, &start, &token()).await, 200).await;
        clock.advance(5);
        let path = if action == "stop" {
            "/api/v1/printers/demo/stop".to_owned()
        } else {
            format!("/api/v1/jobs/{id}/cancel")
        };
        accepted(&app, confirmed(&app, &path, &token()).await, 200).await;
        accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
        safety.flush_history().await;
        assert_documented_data_files(dir.path());
    }
    queue_add(&app, "demo").await;
    accepted(&app, get("/api/v1/queue"), 200).await;
    accepted(&app, get("/api/v1/history"), 200).await;
    safety.flush_history().await;
    let files = assert_documented_data_files(dir.path());
    for required in [
        "jobs.json",
        "saved.json",
        "safety.json",
        "confirmations.json",
        "queue.json",
        "history.jsonl",
        "history-pending.json",
        "history.lock",
    ] {
        assert!(
            files.iter().any(|file| file == required),
            "Lifecycle did not exercise {required}"
        );
    }
    assert!(files
        .iter()
        .any(|file| file.starts_with("stop-") && file.ends_with(".json")));
}

#[test]
fn cli_preparation_writes_only_documented_data_files() {
    let root = tempfile::tempdir().unwrap();
    let config = private_config(root.path(), CONFIG);
    let input = root.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let output = cli(
        &config,
        &[
            "print",
            input.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let files = assert_documented_data_files(&root.path().join("data"));
    assert!(files
        .iter()
        .any(|file| file.starts_with("simulation-") && file.ends_with(".json")));
}

#[tokio::test]
async fn action_error_replies_identify_only_not_sent() {
    for act in ["stop", "cancel"] {
        for failure in ["not_sent", "refused", "failed"] {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(TestClock::default());
            let backend = Arc::new(HeaderBackend {
                inner: simulation(clock.clone()),
                actions: AtomicU64::new(0),
                failure: Some(failure),
            });
            let app = router(backend.clone(), settings(dir.path(), clock));
            let job = ready(&app).await;
            let id = job["id"].as_str().unwrap();
            let token = || dutchman_print::new_job_id().unwrap().repeat(2);
            accepted(
                &app,
                confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                200,
            )
            .await;
            let path = if act == "stop" {
                "/api/v1/printers/demo/stop".to_owned()
            } else {
                format!("/api/v1/jobs/{id}/cancel")
            };
            let before = backend.actions.load(Ordering::SeqCst);
            let request = confirmed(&app, &path, &token()).await;
            let (status, _, bytes) = send(&app, request).await;
            assert_eq!(status.as_u16(), if failure == "failed" { 500 } else { 409 });
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let mut expected = json!({"error": "No command left the backend. Read fresh status and confirm again."});
            if failure == "not_sent" {
                expected["sent"] = json!(false);
            }
            assert_eq!(body, expected, "{act}: {failure}");
            assert_eq!(backend.actions.load(Ordering::SeqCst), before + 1);
        }
    }
}

// Compare every report field, including future timestamps and outcomes. A detail
// may be added only when it explicitly says that no command was sent.
fn assert_unsent_job(before: &Value, after: &Value) {
    let mut after = after.clone();
    if after.get("detail") != before.get("detail") {
        let detail = after["detail"].as_str().unwrap();
        assert!(detail.contains("Nothing was sent") || detail.contains("No command left"));
        after.as_object_mut().unwrap().remove("detail");
        if let Some(detail) = before.get("detail") {
            after["detail"] = detail.clone();
        }
    }
    assert_eq!(&after, before);
}

// Read the durable history with both CLI presentations as well as the API.
// Copy only the history log: a second process must not reconcile the live
// server's pending jobs as though the server had restarted.
async fn unsent_history_views(app: &Router, data: &Path) -> (Value, Vec<u8>, Vec<Vec<u8>>) {
    let rows = accepted(app, get("/api/v1/history"), 200).await;
    let (status, _, csv) = send(app, get("/api/v1/history?format=csv")).await;
    assert_eq!(status, StatusCode::OK);
    let root = tempfile::tempdir().unwrap();
    let config = private_config(root.path(), CONFIG);
    let copy = root.path().join("data");
    std::fs::create_dir(&copy).unwrap();
    match std::fs::read(data.join("history.jsonl")) {
        Ok(bytes) => std::fs::write(copy.join("history.jsonl"), bytes).unwrap(),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
    }
    let mut outputs = Vec::new();
    for args in [
        vec!["history"],
        vec!["history", "--json"],
        vec!["history", "--csv"],
    ] {
        let out = cli(&config, &args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if args.contains(&"--json") {
            assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap(), rows);
        } else if args.contains(&"--csv") {
            assert_eq!(out.stdout, csv);
        }
        outputs.push(out.stdout);
    }
    (rows, csv, outputs)
}

// Keep an unrelated queue proposal present while each control is refused.
#[tokio::test]
async fn not_sent_controls_preserve_history_bed_receipts_and_queue() {
    for action in ["start", "stop", "cancel", "pause", "resume"] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let inner = simulation(clock.clone());
        let backend = Arc::new(HeaderBackend {
            inner: inner.clone(),
            actions: AtomicU64::new(0),
            failure: Some(if action == "start" {
                "not_sent_start"
            } else {
                "not_sent"
            }),
        });
        let (app, safety) =
            dutchman_print::router_with_shutdown(backend, settings(dir.path(), clock));
        queue_add(&app, "any").await;
        let job = ready(&app).await;
        let id = job["id"].as_str().unwrap();
        let token = || dutchman_print::new_job_id().unwrap().repeat(2);
        if action != "start" {
            accepted(
                &app,
                confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                200,
            )
            .await;
        }
        if action == "resume" {
            inner.pause("demo").await.unwrap();
        }
        let before = accepted(&app, get("/api/v1/printers"), 200).await;
        let queue = accepted(&app, get("/api/v1/queue"), 200).await;
        let report = accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await;
        safety.flush_history().await;
        let views = unsent_history_views(&app, dir.path()).await;
        let history = accepted(&app, get("/api/v1/history"), 200).await;
        let path = if action == "cancel" || action == "start" {
            format!("/api/v1/jobs/{id}/{action}")
        } else {
            format!("/api/v1/printers/demo/{action}")
        };
        let request = confirmed(&app, &path, &token()).await;
        let (status, _, bytes) = send(&app, request).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}");
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["sent"], false, "{action}: {reply}");
        safety.flush_history().await;
        assert_unsent_job(
            &report,
            &accepted(&app, get(&format!("/api/v1/jobs/{id}")), 200).await,
        );
        assert_eq!(
            unsent_history_views(&app, dir.path()).await,
            views,
            "{action}"
        );
        assert_eq!(
            accepted(&app, get("/api/v1/history"), 200).await,
            history,
            "{action}"
        );
        assert_eq!(
            accepted(&app, get("/api/v1/queue"), 200).await,
            queue,
            "{action}"
        );
        let after = accepted(&app, get("/api/v1/printers"), 200).await;
        assert_eq!(
            after[0]["needs_clearing"], before[0]["needs_clearing"],
            "{action}"
        );
        assert!(
            !std::fs::read_dir(dir.path()).unwrap().any(|entry| {
                let name = entry.unwrap().file_name();
                name.to_string_lossy().starts_with("stop-")
            }),
            "{action}"
        );
    }
}

#[tokio::test]
async fn not_sent_queue_dispatch_preserves_entry_and_history() {
    for target in ["demo", "any"] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock::default());
        let backend = Arc::new(HeaderBackend {
            inner: simulation(clock.clone()),
            actions: AtomicU64::new(0),
            failure: Some("not_sent_first_start"),
        });
        let (app, safety) =
            dutchman_print::router_with_shutdown(backend.clone(), settings(dir.path(), clock));
        let entry = queue_add(&app, target).await;
        let id = entry["id"].as_str().unwrap();
        queue_clear(&app, "demo").await;
        // Clearing the bed counts as an action; this test counts Start attempts only.
        backend.actions.store(0, Ordering::SeqCst);
        let confirmation = accepted(
            &app,
            queue_json(
                &format!("/api/v1/queue/{id}/confirmations"),
                json!({"printer":"demo"}),
            ),
            201,
        )
        .await;
        let before = accepted(&app, get("/api/v1/queue"), 200).await;
        let printers = accepted(&app, get("/api/v1/printers"), 200).await;
        let job_path = format!("/api/v1/jobs/{}", entry["job"].as_str().unwrap());
        let report = accepted(&app, get(&job_path), 200).await;
        safety.flush_history().await;
        let views = unsent_history_views(&app, dir.path()).await;
        let history = accepted(&app, get("/api/v1/history"), 200).await;
        let (status, _, bytes) = send(&app, queue_dispatch(id, &confirmation)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["sent"], false);
        assert_eq!(backend.actions.load(Ordering::SeqCst), 1);
        safety.flush_history().await;
        assert_unsent_job(&report, &accepted(&app, get(&job_path), 200).await);
        assert_eq!(
            unsent_history_views(&app, dir.path()).await,
            views,
            "{target}"
        );
        // The entry stays queued, unreserved, with the refusal as its reason.
        let mut queue = accepted(&app, get("/api/v1/queue"), 200).await;
        assert_eq!(queue[0]["reason"], reply["error"], "{target}");
        queue[0].as_object_mut().unwrap().remove("reason");
        let mut before = before;
        before[0].as_object_mut().unwrap().remove("reason");
        assert_eq!(queue, before, "{target}");
        assert_eq!(accepted(&app, get("/api/v1/history"), 200).await, history);
        let after = accepted(&app, get("/api/v1/printers"), 200).await;
        assert_eq!(after[0]["needs_clearing"], printers[0]["needs_clearing"]);
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("stop-")));
        assert_eq!(queue[0]["attempted"], false);
        let proposals = accepted(&app, get("/api/v1/queue/proposals"), 200).await;
        assert_eq!(proposals[0]["id"], entry["id"]);
        assert_eq!(proposals[0]["printer"], "demo");
        // A consumed confirmation cannot silently resend Start.
        assert_eq!(
            send(&app, queue_dispatch(id, &confirmation)).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(backend.actions.load(Ordering::SeqCst), 1);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}/", listener.local_addr().unwrap());
        let served = app.clone();
        let serving = tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
        let config = private_config(dir.path(), CONFIG);
        let cli_id = id.to_string();
        let out = tokio::task::spawn_blocking(move || {
            cli(
                &config,
                &[
                    "queue",
                    "--json",
                    "--server",
                    &server,
                    "dispatch",
                    &cli_id,
                    "--printer",
                    "demo",
                    "--yes",
                ],
            )
        })
        .await
        .unwrap();
        serving.abort();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let started: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(started["state"], "printing");
        assert_eq!(backend.actions.load(Ordering::SeqCst), 2);
        assert!(accepted(&app, get("/api/v1/queue"), 200)
            .await
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            send(&app, queue_dispatch(id, &confirmation)).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(backend.actions.load(Ordering::SeqCst), 2);
        // End the synthetic job so the durable history contains its single Start.
        backend
            .inner
            .cancel(started["id"].as_str().unwrap())
            .await
            .unwrap();
        accepted(
            &app,
            get(&format!("/api/v1/jobs/{}", started["id"].as_str().unwrap())),
            200,
        )
        .await;
        safety.flush_history().await;
        // The bed acknowledgement has its own row; the job has exactly one, for its one Start.
        let rows: Vec<_> = accepted(&app, get("/api/v1/history"), 200)
            .await
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["outcome"] != "bed_clear")
            .cloned()
            .collect();
        assert_eq!(rows.len(), 1, "{target}: {rows:?}");
        assert!(rows[0]["started_at"].is_string());
        assert_eq!(rows[0]["job_id"], started["id"]);
    }
}

// Faults are armed only after setup and confirmation, so each row reaches the
// intended boundary rather than failing an earlier prerequisite.
struct DeliveryMatrixBackend {
    inner: Arc<Simulated>,
    telemetry: Option<Arc<dyn Backend>>,
    fault: AtomicU64,
    review: bool,
    hits: AtomicU64,
}
impl DeliveryMatrixBackend {
    fn failure(&self) -> Result<(), Error> {
        let fault = self.fault.load(Ordering::SeqCst);
        if fault == 0 {
            return Ok(());
        }
        self.hits.fetch_add(1, Ordering::SeqCst);
        let message = "No command left the backend. Read fresh status and confirm again.".into();
        Err(if fault == 1 {
            Error::NotSent(message)
        } else {
            Error::Failed(message)
        })
    }
}
impl Backend for DeliveryMatrixBackend {
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(printer)
    }
    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        match &self.telemetry {
            Some(remote) => remote.printers(),
            None => self.inner.printers(),
        }
    }
    fn review_action<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, ()> {
        Box::pin(async move {
            if self.review {
                self.failure()?;
            }
            Ok(())
        })
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        self.inner.prepare(id, path, printer, options)
    }
    forward_job!(job);
    fn start<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            self.failure()?;
            self.inner.start(id).await
        })
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            self.failure()?;
            self.inner.cancel(id).await
        })
    }
    fn pause<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            self.failure()?;
            self.inner.pause(id).await
        })
    }
    fn resume<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        Box::pin(async move {
            self.failure()?;
            self.inner.resume(id).await
        })
    }
    fn clear<'a>(&'a self, printer: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        Box::pin(async move {
            self.failure()?;
            self.inner.clear(printer).await
        })
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        Box::pin(async move {
            self.failure()?;
            self.inner.stop(printer, identity, name, path).await
        })
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}

#[tokio::test]
async fn every_documented_delivery_route_preserves_error_and_delivery_marker() {
    // These are the nine routes called out in print-api.md. Confirmation routes
    // cannot send a command: their unclassified backend failure must still omit
    // the marker, just as an uncertain action outcome does.
    for route in [
        "confirmations",
        "start",
        "cancel",
        "pause",
        "resume",
        "stop",
        "clear",
        "queue-confirmations",
        "dispatch",
    ] {
        for fault in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(TestClock::default());
            let remote = matches!(route, "confirmations" | "clear");
            let mut server = None;
            let telemetry: Option<Arc<dyn Backend>> = if remote {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                let fixture = Router::new().route(
                    "/api/v1/status",
                    axum::routing::get(|| async {
                        axum::Json(
                            json!({"printer":{"state":"IDLE","temp_nozzle":20.0,"temp_bed":20.0}}),
                        )
                    }),
                );
                server = Some(tokio::spawn(async move {
                    axum::serve(listener, fixture).await.unwrap();
                }));
                let config: Config = toml::from_str(&format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='prusalink'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nid='demo'\nname='Demo printer'\nmodel='Example model'\nurl='{url}'\napi_key='synthetic-key'\n")).unwrap();
                Some(Arc::new(
                    dutchman_print::printers::Printers::new(config).unwrap(),
                ))
            } else {
                None
            };
            let backend = Arc::new(DeliveryMatrixBackend {
                inner: simulation(clock.clone()),
                telemetry,
                fault: AtomicU64::new(0),
                review: matches!(route, "confirmations" | "queue-confirmations"),
                hits: AtomicU64::new(0),
            });
            let app = router(backend.clone(), settings(dir.path(), clock));
            let token = || dutchman_print::new_job_id().unwrap().repeat(2);
            let request = if remote {
                if route == "confirmations" {
                    queue_json(
                        "/api/v1/confirmations",
                        json!({"action":"clear","printer":"demo"}),
                    )
                } else {
                    confirmed(&app, "/api/v1/printers/demo/clear", &token()).await
                }
            } else if matches!(route, "queue-confirmations" | "dispatch") {
                let entry = queue_add(&app, "demo").await;
                queue_clear(&app, "demo").await;
                let id = entry["id"].as_str().unwrap();
                let path = format!("/api/v1/queue/{id}/confirmations");
                if route == "queue-confirmations" {
                    queue_json(&path, json!({"printer":"demo"}))
                } else {
                    let confirmation =
                        accepted(&app, queue_json(&path, json!({"printer":"demo"})), 201).await;
                    queue_dispatch(id, &confirmation)
                }
            } else {
                let job = ready(&app).await;
                let id = job["id"].as_str().unwrap();
                if route != "start" {
                    accepted(
                        &app,
                        confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await,
                        200,
                    )
                    .await;
                }
                if route == "resume" {
                    backend.inner.pause("demo").await.unwrap();
                }
                let path = if matches!(route, "start" | "cancel") {
                    format!("/api/v1/jobs/{id}/{route}")
                } else {
                    format!("/api/v1/printers/demo/{route}")
                };
                confirmed(&app, &path, &token()).await
            };
            backend.fault.store(fault, Ordering::SeqCst);
            let (status, _, bytes) = send(&app, request).await;
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                status,
                if fault == 1 {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                },
                "{route}/{fault}: {body}"
            );
            // Exact message from action_error_replies_identify_only_not_sent.
            let mut expected = json!({"error":"No command left the backend. Read fresh status and confirm again."});
            if fault == 1 {
                expected["sent"] = json!(false);
            }
            assert_eq!(body, expected, "{route}/{fault}");
            assert_eq!(backend.hits.load(Ordering::SeqCst), 1, "{route}/{fault}");
            if let Some(server) = server {
                server.abort();
            }
        }
    }
}

// Exercise the real client against the same simulated service and typed faults
// as the API matrix, rather than replaying canned JSON error documents.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_queue_controls_match_api_delivery_errors() {
    for route in ["confirmations", "clear", "queue-confirmations", "dispatch"] {
        for fault in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(TestClock::default());
            let remote = matches!(route, "confirmations" | "clear");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let telemetry_app = Router::new().route(
                "/api/v1/status",
                axum::routing::get(|| async {
                    axum::Json(
                        json!({"printer":{"state":"IDLE","temp_nozzle":20.0,"temp_bed":20.0}}),
                    )
                }),
            );
            let telemetry_server = tokio::spawn(async move {
                axum::serve(listener, telemetry_app).await.unwrap();
            });
            let config: Config = toml::from_str(&format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='prusalink'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nid='demo'\nname='Demo'\nmodel='Synthetic'\nurl='{url}'\napi_key='synthetic-key'\n")).unwrap();
            let backend = Arc::new(DeliveryMatrixBackend {
                inner: simulation(clock.clone()),
                telemetry: if remote {
                    Some(
                        Arc::new(dutchman_print::printers::Printers::new(config).unwrap())
                            as Arc<dyn Backend>,
                    )
                } else {
                    None
                },
                fault: AtomicU64::new(0),
                review: matches!(route, "confirmations" | "queue-confirmations"),
                hits: AtomicU64::new(0),
            });
            let app = router(backend.clone(), settings(dir.path(), clock));
            let entry = queue_add(&app, "demo").await;
            let id = entry["id"].as_str().unwrap().to_owned();
            queue_clear(&app, "demo").await;
            let path = format!("/api/v1/queue/{id}/confirmations");
            let request = match route {
                "confirmations" => queue_json(
                    "/api/v1/confirmations",
                    json!({"action":"clear","printer":"demo"}),
                ),
                "clear" => {
                    confirmed(
                        &app,
                        "/api/v1/printers/demo/clear",
                        &dutchman_print::new_job_id().unwrap().repeat(2),
                    )
                    .await
                }
                "queue-confirmations" => queue_json(&path, json!({"printer":"demo"})),
                _ => {
                    let confirmation =
                        accepted(&app, queue_json(&path, json!({"printer":"demo"})), 201).await;
                    queue_dispatch(&id, &confirmation)
                }
            };
            backend.fault.store(fault, Ordering::SeqCst);
            let (status, _, bytes) = send(&app, request).await;
            assert_eq!(
                status,
                if fault == 1 {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            );
            let expected: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                expected.get("sent"),
                if fault == 1 {
                    Some(&json!(false))
                } else {
                    None
                }
            );
            // An uncertain dispatch consumes its attempt. Use a fresh queued
            // job for the binary so this comparison cannot retry that Start.
            backend.fault.store(0, Ordering::SeqCst);
            // Only the head of the queue is proposed for a printer: take away the first
            // entry, if the failed attempt left it queued, so the next one is the head.
            let request = Request::delete(format!("/api/v1/queue/{id}"))
                .body(Body::empty())
                .unwrap();
            let removed = send(&app, request).await.0;
            assert!(
                matches!(removed, StatusCode::NO_CONTENT | StatusCode::NOT_FOUND),
                "{route}/{fault}: {removed}"
            );
            let cli_entry = queue_add(&app, "demo").await;
            let id = cli_entry["id"].as_str().unwrap().to_owned();
            queue_clear(&app, "demo").await;
            backend.fault.store(fault, Ordering::SeqCst);
            backend.hits.store(0, Ordering::SeqCst);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let server = format!("http://{}", listener.local_addr().unwrap());
            let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let config = private_config(dir.path(), CONFIG);
            let out = tokio::time::timeout(
                Duration::from_secs(90),
                tokio::task::spawn_blocking(move || {
                    let mut args = vec![
                        "queue",
                        "--json",
                        "--server",
                        &server,
                        "dispatch",
                        &id,
                        "--printer",
                        "demo",
                        "--yes",
                    ];
                    if remote {
                        args.push("--bed-clear");
                    }
                    cli(&config, &args)
                }),
            )
            .await
            .unwrap()
            .unwrap();
            serving.abort();
            telemetry_server.abort();
            assert_eq!(
                out.status.code(),
                Some(1),
                "{route}/{fault}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(actual, expected, "{route}/{fault}");
            assert_eq!(
                backend.hits.load(Ordering::SeqCst),
                1,
                "{route}/{fault}: do not retry"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_uncertain_pause_matches_simulated_api_delivery_error() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let text = format!("{CONFIG}pause_uncertain = true\n");
    let backend = Arc::new(Simulated::new(toml::from_str(&text).unwrap(), clock.clone()).unwrap());
    // The service keeps its state apart from the command line's, in a folder made first.
    std::fs::create_dir_all(dir.path().join("api")).unwrap();
    let app = router(backend, settings(&dir.path().join("api"), clock));
    let job = ready(&app).await;
    let start = confirmed(
        &app,
        &format!("/api/v1/jobs/{}/start", job["id"].as_str().unwrap()),
        &dutchman_print::new_job_id().unwrap().repeat(2),
    )
    .await;
    accepted(&app, start, 200).await;
    let request = confirmed(
        &app,
        "/api/v1/printers/demo/pause",
        &dutchman_print::new_job_id().unwrap().repeat(2),
    )
    .await;
    let (status, _, bytes) = send(&app, request).await;
    assert!(!status.is_success());
    let expected: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(expected.get("sent").is_none());
    let config = private_config(dir.path(), &text);
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let out = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::task::spawn_blocking(move || {
            let started = cli(
                &config,
                &[
                    "print",
                    input.to_str().unwrap(),
                    "--printer",
                    "demo",
                    "--bed-clear",
                    "--yes",
                    "--json",
                ],
            );
            assert!(
                started.status.success(),
                "{}",
                String::from_utf8_lossy(&started.stderr)
            );
            cli(&config, &["pause", "demo", "--yes"])
        }),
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
    let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(actual, expected);
}

// Compare the command line's error with the API's for one scripted simulated control.
// The same config drives both, so both see the same message and delivery outcome.
async fn assert_cli_matches_api(action: &str, unsent: bool) {
    let key = if unsent {
        "unsent_controls"
    } else {
        "uncertain_controls"
    };
    let text = format!("{CONFIG}{key} = [\"{action}\"]\n");
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let backend = Arc::new(Simulated::new(toml::from_str(&text).unwrap(), clock.clone()).unwrap());
    // The service keeps its state apart from the command line's, in a folder made first.
    std::fs::create_dir_all(dir.path().join("api")).unwrap();
    let app = router(backend.clone(), settings(&dir.path().join("api"), clock));
    let job = ready(&app).await;
    let id = job["id"].as_str().unwrap();
    let token = || dutchman_print::new_job_id().unwrap().repeat(2);
    if action != "start" {
        let start = confirmed(&app, &format!("/api/v1/jobs/{id}/start"), &token()).await;
        accepted(&app, start, 200).await;
    }
    if action == "resume" {
        backend.pause("demo").await.unwrap();
    }
    let path = match action {
        "start" | "cancel" => format!("/api/v1/jobs/{id}/{action}"),
        _ => format!("/api/v1/printers/demo/{action}"),
    };
    let request = confirmed(&app, &path, &token()).await;
    let (status, _, bytes) = send(&app, request).await;
    assert!(!status.is_success(), "{action}: {status}");
    let expected: Value = serde_json::from_slice(&bytes).unwrap();
    let not_sent = json!(false);
    assert_eq!(
        expected.get("sent"),
        unsent.then_some(&not_sent),
        "{action}: {expected}"
    );
    let config = private_config(dir.path(), &text);
    let input = dir.path().join("part.3mf");
    std::fs::write(&input, model()).unwrap();
    let action = action.to_owned();
    let out = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::task::spawn_blocking(move || {
            let print = [
                "print",
                input.to_str().unwrap(),
                "--printer",
                "demo",
                "--bed-clear",
                "--yes",
                "--json",
            ];
            if action == "start" {
                return cli(&config, &print);
            }
            let started = cli(&config, &print);
            assert!(
                started.status.success(),
                "{}",
                String::from_utf8_lossy(&started.stderr)
            );
            let job: Value = serde_json::from_slice(&started.stdout).unwrap();
            let job = job["id"].as_str().unwrap().to_owned();
            if action == "resume" {
                let paused = cli(&config, &["pause", "demo", "--yes"]);
                assert!(
                    paused.status.success(),
                    "{}",
                    String::from_utf8_lossy(&paused.stderr)
                );
            }
            match action.as_str() {
                "cancel" => cli(&config, &["cancel", &job, "--yes"]),
                other => cli(&config, &[other, "demo", "--yes"]),
            }
        }),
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
    let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(actual, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_not_sent_pause_matches_api() {
    assert_cli_matches_api("pause", true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_not_sent_resume_matches_api() {
    assert_cli_matches_api("resume", true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_not_sent_stop_matches_api() {
    assert_cli_matches_api("stop", true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_not_sent_cancel_matches_api() {
    assert_cli_matches_api("cancel", true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_not_sent_start_matches_api() {
    assert_cli_matches_api("start", true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_uncertain_resume_matches_api() {
    assert_cli_matches_api("resume", false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_uncertain_stop_matches_api() {
    assert_cli_matches_api("stop", false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_uncertain_cancel_matches_api() {
    assert_cli_matches_api("cancel", false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_uncertain_start_matches_api() {
    assert_cli_matches_api("start", false).await;
}
