//! Refusal matrix uses the production router without opening a socket.
use super::*;
use crate::backend::{Estimate, Printer, Reply};
use std::path::Path as FilePath;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt as _;

#[derive(Default)]
struct Spy(AtomicUsize);
impl Spy {
    fn command<T: Send>(&self) -> Reply<'_, T> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(Error::Unavailable) })
    }
}
impl Backend for Spy {
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn prepare<'a>(
        &'a self,
        _: &'a str,
        _: &'a FilePath,
        _: &'a str,
        _: Options,
    ) -> Reply<'a, Estimate> {
        self.command()
    }
    fn start<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn cancel<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn pause<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn resume<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn clear<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        self.command()
    }
    fn stop<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        self.command()
    }
    fn job<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::NotFound) })
    }
    fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        // Discarding metadata after a refused upload is not a machine command.
        Box::pin(async { Ok(()) })
    }
}
const ROUTES: &[(&str, &str)] = &[
    ("GET", "/healthz"),
    ("GET", "/"),
    ("GET", "/farm"),
    ("GET", "/farm.js"),
    ("GET", "/farm.css"),
    ("GET", "/api/v1/history"),
    ("GET", "/api/v1/history/summary"),
    ("GET", "/api/v1/printers"),
    ("GET", "/api/v1/printers/{id}/check"),
    ("GET", "/api/v1/jobs"),
    ("POST", "/api/v1/jobs"),
    ("GET", "/api/v1/jobs/{id}"),
    ("GET", "/api/v1/jobs/{id}/preview.png"),
    ("POST", "/api/v1/confirmations"),
    ("POST", "/api/v1/jobs/{id}/start"),
    ("POST", "/api/v1/jobs/{id}/cancel"),
    ("POST", "/api/v1/printers/{id}/stop"),
    ("POST", "/api/v1/printers/{id}/pause"),
    ("POST", "/api/v1/printers/{id}/resume"),
    ("POST", "/api/v1/printers/{id}/clear"),
    ("GET", "/api/v1/queue"),
    ("POST", "/api/v1/queue"),
    ("GET", "/api/v1/queue/proposals"),
    ("DELETE", "/api/v1/queue/{id}"),
    ("POST", "/api/v1/queue/{id}/move"),
    ("POST", "/api/v1/queue/{id}/confirmations"),
    ("POST", "/api/v1/queue/{id}/dispatch"),
];
fn json_route(path: &str) -> bool {
    path == "/api/v1/confirmations"
        || path == "/api/v1/queue"
        || path.ends_with("/move")
        || path.ends_with("/confirmations")
}
fn action(path: &str) -> bool {
    ["/start", "/cancel", "/stop", "/pause", "/resume", "/clear"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}
async fn check(
    method: &str,
    path: &str,
    login: Option<&str>,
    content: &str,
    body: String,
    status: u16,
    message: &str,
) {
    let dir = tempfile::tempdir().unwrap();
    let spy = Arc::new(Spy::default());
    let router = router(
        spy.clone(),
        ServerConfig {
            login: Some(("user".into(), "pass".into())),
            storage: StorageConfig {
                data_dir: dir.path().to_owned(),
                min_free: 0,
                max_upload: 32,
                ..StorageConfig::default()
            },
            ..ServerConfig::default()
        },
    );
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, content)
        .header("Plugin-Confirmation", "a".repeat(64));
    if let Some(login) = login {
        request = request.header(header::AUTHORIZATION, login);
    }
    let response = router
        .oneshot(request.body(axum::body::Body::from(body)).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), status, "{method} {path}");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    if status == 405 {
        assert!(response.headers().contains_key(header::ALLOW));
    }
    if status == 401 {
        assert!(response.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap()
            .starts_with("Basic"));
    }
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    // A queue confirmation refused before any attempt also says that nothing was sent.
    let unsent = path.contains("/queue/") && path.ends_with("/confirmations") && status == 409;
    assert_eq!(
        value.get("sent"),
        unsent.then_some(&serde_json::json!(false)),
        "{method} {path}"
    );
    assert_eq!(value.as_object().unwrap().len(), 1 + usize::from(unsent));
    let error = value["error"].as_str().unwrap();
    assert!(
        error.contains(message),
        "{method} {path}: {error:?}, expected {message:?}"
    );
    assert_eq!(spy.0.load(Ordering::SeqCst), 0, "{method} {path}");
}
const LOGIN: Option<&str> = Some("Basic dXNlcjpwYXNz");
#[tokio::test]
async fn wrong_method() {
    for &(_, path) in ROUTES {
        check(
            "PUT",
            &path.replace("{id}", "missing"),
            LOGIN,
            "application/json",
            String::new(),
            405,
            "Method Not Allowed",
        )
        .await;
    }
}
#[tokio::test]
async fn missing_login() {
    for &(method, path) in ROUTES.iter().filter(|(_, p)| *p != "/healthz") {
        check(
            method,
            &path.replace("{id}", "missing"),
            None,
            "application/json",
            String::new(),
            401,
            "Sign in to use Dutchman Print.",
        )
        .await;
    }
}
#[tokio::test]
async fn wrong_login() {
    for &(method, path) in ROUTES.iter().filter(|(_, p)| *p != "/healthz") {
        check(
            method,
            &path.replace("{id}", "missing"),
            Some("Basic dXNlcjp3cm9uZw=="),
            "application/json",
            String::new(),
            401,
            "Sign in to use Dutchman Print.",
        )
        .await;
    }
}
#[tokio::test]
async fn wrong_content_type() {
    for &(method, path) in ROUTES
        .iter()
        .filter(|(m, p)| *m == "POST" && (json_route(p) || *p == "/api/v1/jobs"))
    {
        check(
            method,
            &path.replace("{id}", "missing"),
            LOGIN,
            "text/plain",
            "{}".into(),
            415,
            if path == "/api/v1/jobs" {
                "3mf"
            } else {
                "application/json"
            },
        )
        .await;
    }
}
#[tokio::test]
async fn malformed_json() {
    for &(method, path) in ROUTES
        .iter()
        .filter(|(m, p)| *m == "POST" && (json_route(p) || action(p)))
    {
        check(
            method,
            &path.replace("{id}", "missing"),
            LOGIN,
            "application/json",
            "{".into(),
            400,
            if action(path) {
                "Use a confirmation id in JSON."
            } else {
                "Failed to parse the request body as JSON"
            },
        )
        .await;
    }
}
#[tokio::test]
async fn unknown_field() {
    check(
        "POST",
        "/api/v1/jobs?unexpected=true",
        LOGIN,
        "model/3mf",
        String::new(),
        400,
        "Use each documented job field once.",
    )
    .await;
    for &(method, path) in ROUTES
        .iter()
        .filter(|(m, p)| *m == "POST" && (json_route(p) || action(p)))
    {
        check(
            method,
            &path.replace("{id}", "missing"),
            LOGIN,
            "application/json",
            r#"{"unexpected":true}"#.into(),
            if action(path) { 400 } else { 422 },
            if action(path) {
                "Use a confirmation id in JSON."
            } else {
                "unknown field"
            },
        )
        .await;
    }
    for path in [
        "/api/v1/history?unexpected=true",
        "/api/v1/history/summary?unexpected=true",
    ] {
        check(
            "GET",
            path,
            LOGIN,
            "application/json",
            String::new(),
            400,
            "unknown field",
        )
        .await;
    }
}
#[tokio::test]
async fn oversized_body() {
    check(
        "POST",
        "/api/v1/jobs?printer=missing",
        LOGIN,
        "model/3mf",
        "x".repeat(33),
        413,
        "The upload is too big. Choose a smaller 3MF file.",
    )
    .await;
    for &(method, path) in ROUTES
        .iter()
        .filter(|(m, p)| *m == "POST" && (json_route(p) || action(p)))
    {
        check(
            method,
            &path.replace("{id}", "missing"),
            LOGIN,
            "application/json",
            " ".repeat(4097),
            if action(path) { 400 } else { 413 },
            if action(path) {
                "Use a small confirmation body."
            } else {
                "length limit"
            },
        )
        .await;
    }
}
#[tokio::test]
async fn unknown_id() {
    ids("missing").await;
}
#[tokio::test]
async fn path_traversal_id() {
    ids("%2E%2E%2Foutside").await;
}
async fn ids(id: &str) {
    for &(method, path) in ROUTES.iter().filter(|(_, p)| p.contains("{id}")) {
        let (status, message) = if action(path) {
            (403, "This action needs confirmation")
        } else if path.ends_with("/preview.png") {
            (404, "This job has no preview.")
        } else if path.ends_with("/confirmations") {
            (
                409,
                "Choose this entry's current proposed printer and confirm again.",
            )
        } else if path.contains("/queue/") {
            (404, "Queue entry not found.")
        } else {
            (404, "Printer or job not found. Check its id.")
        };
        let body = if path.ends_with("/move") {
            r#"{"position":0}"#
        } else if path.ends_with("/confirmations") {
            r#"{"printer":"missing"}"#
        } else {
            "{}"
        };
        check(
            method,
            &path.replace("{id}", id),
            LOGIN,
            "application/json",
            body.into(),
            status,
            message,
        )
        .await;
    }
}

#[tokio::test]
async fn multipart_text_body_limit_is_413() {
    check(
        "POST", "/api/v1/jobs", LOGIN,
        "multipart/form-data; boundary=synthetic",
        format!("--synthetic\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\n{}\r\n--synthetic--\r\n", "x".repeat((1 << 20) + 33)),
        413, "Cannot read the multipart upload.",
    ).await;
}

#[test]
fn validation_storage_errors_are_500_and_bad_archives_are_400() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.3mf");
    let scratch = dir.path().join("check");
    let limits = StorageConfig::default().zip;
    let error = crate::upload::check_3mf_for_service(&path, &scratch, limits)
        .err()
        .unwrap();
    assert_eq!(
        validation_error(error),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot read the 3MF file.".into()
        )
    );
    std::fs::write(&path, b"not a zip").unwrap();
    let error = crate::upload::check_3mf_for_service(&path, &scratch, limits)
        .err()
        .unwrap();
    assert_eq!(
        validation_error(error),
        (StatusCode::BAD_REQUEST, "Choose a 3MF zip file.".into())
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    zip.start_file(
        "3D/synthetic.model",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"synthetic").unwrap();
    zip.finish().unwrap();
    std::fs::write(&scratch, b"occupied").unwrap();
    let error = crate::upload::check_3mf_for_service(&path, &scratch, limits)
        .err()
        .unwrap();
    assert_eq!(
        validation_error(error),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot create the 3MF check folder.".into()
        )
    );
}

// Inject a typed refusal without opening a socket or issuing a machine command.
const DELIVERY_REFUSAL: &str = "Synthetic refusal before dispatch. Read fresh status.";
struct DeliveryRefusal;
impl DeliveryRefusal {
    fn command<T: Send>(&self) -> Reply<'_, T> {
        Box::pin(async { Err(Error::NotSent(DELIVERY_REFUSAL.into())) })
    }
}
impl Backend for DeliveryRefusal {
    fn check_action(&self, _: &str, _: &str) -> Result<(), Error> {
        Err(Error::NotSent(DELIVERY_REFUSAL.into()))
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        self.command()
    }
    fn prepare<'a>(
        &'a self,
        _: &'a str,
        _: &'a FilePath,
        _: &'a str,
        _: Options,
    ) -> Reply<'a, Estimate> {
        self.command()
    }
    fn start<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn cancel<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn pause<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn resume<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn clear<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        self.command()
    }
    fn stop<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        self.command()
    }
    fn job<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        self.command()
    }
    fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        // Discarding metadata after a refused upload is not a machine command.
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn every_documented_delivery_error_route_preserves_false() {
    let docs = include_str!("../../../docs/print-api.md");
    let definition = docs
        .split("### How the service knows nothing was sent\n")
        .nth(1)
        .unwrap();
    let routes: Vec<_> = definition
        .lines()
        .filter_map(|line| line.strip_prefix("- `POST "))
        .filter_map(|line| line.strip_suffix('`'))
        .collect();
    assert_eq!(routes.len(), 9);
    for route in routes {
        if route.starts_with("/api/v1/queue/") {
            // Queue routes reach a send only after matching a saved, reviewed job; the queue
            // tests cover their unsent replies (start_failure_releases_only_proven_unsent_reservations).
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("queue.json"),
            // A queued job starts only through queue dispatch, so the start route gets an
            // empty queue.
            serde_json::to_vec(&if route == "/api/v1/jobs/{id}/start" {
                vec![]
            } else {
                vec![queue::Entry {
                    id: "a".repeat(32),
                    job: "b".repeat(32),
                    target: "demo".into(),
                    profile: None,
                    kind: None,
                    reason: None,
                    prepared: Some("b".repeat(32)),
                    attempted: false,
                    copy: None,
                    file_model: None,
                }]
            })
            .unwrap(),
        )
        .unwrap();
        let app = router(
            Arc::new(DeliveryRefusal),
            ServerConfig {
                storage: StorageConfig {
                    data_dir: dir.path().to_owned(),
                    min_free: 0,
                    ..StorageConfig::default()
                },
                ..ServerConfig::default()
            },
        );
        let id = if route.contains("/queue/") {
            "a".repeat(32)
        } else {
            "b".repeat(32)
        };
        let body = if route == "/api/v1/confirmations" {
            r#"{"action":"stop","printer":"demo"}"#
        } else if route.ends_with("/confirmations") {
            r#"{"printer":"demo"}"#
        } else if route.starts_with("/api/v1/jobs/") {
            // A confirmation id reaches the job lookup, whose refusal must keep sent false.
            r#"{"confirmation":"dddddddddddddddddddddddddddddddd"}"#
        } else {
            ""
        };
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route.replace("{id}", &id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("Plugin-Confirmation", "c".repeat(64))
                    .body(axum::body::Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "{route}: {}",
            String::from_utf8_lossy(&bytes)
        );
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"error": DELIVERY_REFUSAL, "sent": false}),
            "{route}"
        );
    }
}
