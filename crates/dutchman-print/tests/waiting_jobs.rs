//! Prepared jobs that wait for a person: the list, the `jobs` command, and no folder left by
//! an upload that was dropped. Simulated printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use std::path::Path;
use std::pin::Pin;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::Request;
use axum::Router;
use dutchman_print::simulated::{Clock, Simulated};
use dutchman_print::{new_job_id, router, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tower::ServiceExt as _;

const FARM: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example MK9'\n[[printers]]\nid='second'\nname='Second'\nmodel='Example MK9'\n";
const GCODE: &str = "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\nG1 X0\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";

#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}

fn app(dir: &Path, clock: Arc<TestClock>, login: bool) -> Router {
    let backend = Simulated::new(toml::from_str(FARM).unwrap(), clock.clone()).unwrap();
    let mut settings = ServerConfig {
        clock,
        login: login.then(|| ("dutchman".into(), "synthetic".into())),
        ..Default::default()
    };
    settings.storage.data_dir = dir.to_path_buf();
    settings.storage.min_free = 0;
    router(Arc::new(backend), settings)
}

async fn send(app: &Router, request: Request<Body>) -> (u16, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}
async fn get(app: &Router, path: &str) -> Value {
    let (status, value) = send(app, Request::get(path).body(Body::empty()).unwrap()).await;
    assert_eq!(status, 200, "{path}: {value}");
    value
}
async fn post(app: &Router, path: &str, body: Value) -> (u16, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .header("Plugin-Confirmation", new_job_id().unwrap().repeat(2))
        .body(Body::from(body.to_string()))
        .unwrap();
    send(app, request).await
}
async fn upload(app: &Router, printer: &str, name: &str) -> String {
    let request = Request::post(format!("/api/v1/jobs?printer={printer}&name={name}"))
        .header("content-type", "text/x.gcode")
        .body(Body::from(GCODE))
        .unwrap();
    let (status, job) = send(app, request).await;
    assert_eq!(status, 201, "{job}");
    job["id"].as_str().unwrap().to_owned()
}
/// Confirms an action the way a person does.
async fn act(app: &Router, action: &str, printer: &str, job: Option<&str>) {
    let intent = json!({"action":action,"printer":printer,"job":job});
    let (status, challenge) = post(app, "/api/v1/confirmations", intent).await;
    assert_eq!(status, 201, "{challenge}");
    let path = job.map_or(format!("/api/v1/printers/{printer}/{action}"), |id| {
        format!("/api/v1/jobs/{id}/{action}")
    });
    let (status, reply) = post(app, &path, json!({"confirmation":challenge["id"]})).await;
    assert!((200..300).contains(&status), "{status} {reply}");
}
fn ids(listing: &Value) -> Vec<&str> {
    listing["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect()
}
fn folders(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
        .count()
}
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting until {what}"));
}

#[tokio::test]
async fn waiting_jobs_are_listed_newest_first_until_they_start_or_go() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = app(dir.path(), clock.clone(), false);
    let empty = json!({"jobs":[],"more":false});
    assert_eq!(get(&app, "/api/v1/jobs").await, empty);

    clock.0.store(100, Ordering::SeqCst);
    let first = upload(&app, "demo", "lid.gcode").await;
    clock.0.store(200, Ordering::SeqCst);
    let second = upload(&app, "second", "base.gcode").await;
    let listing = get(&app, "/api/v1/jobs").await;
    assert_eq!(ids(&listing), [&second, &first]);
    let row = &listing["jobs"][1];
    assert_eq!(row["name"], "lid.gcode");
    assert_eq!(row["printer"], "demo");
    assert_eq!(row["state"], "ready");
    assert_eq!(row["estimate"]["seconds"], 60);
    assert_eq!(row["added_at"], 100);
    assert_eq!(row["expires_at"], 3700);
    assert_eq!(row["queued"], false);
    assert_eq!(ids(&get(&app, "/api/v1/jobs?printer=demo").await), [&first]);
    assert_eq!(get(&app, "/api/v1/jobs?printer=other").await, empty);
    let wrong = Request::get("/api/v1/jobs?limit=5")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, wrong).await.0, 400);

    act(&app, "clear", "demo", None).await;
    act(&app, "start", "demo", Some(&first)).await;
    assert_eq!(ids(&get(&app, "/api/v1/jobs").await), [&second]);

    // The last second it is kept, then one later. Reading saves and removes nothing.
    let saved = std::fs::read(dir.path().join("saved.json")).unwrap();
    clock.0.store(3800, Ordering::SeqCst);
    assert_eq!(ids(&get(&app, "/api/v1/jobs").await), [&second]);
    clock.0.store(3801, Ordering::SeqCst);
    assert_eq!(get(&app, "/api/v1/jobs").await, empty);
    assert_eq!(std::fs::read(dir.path().join("saved.json")).unwrap(), saved);

    let third = upload(&app, "second", "gone.gcode").await;
    act(&app, "cancel", "second", Some(&third)).await;
    assert_eq!(get(&app, "/api/v1/jobs").await, empty);
}

#[tokio::test]
async fn a_queued_job_is_marked_and_stays() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::default());
    let app = app(dir.path(), clock.clone(), false);
    let job = upload(&app, "demo", "lid.gcode").await;
    let entry = json!({"job":job,"target":"demo"});
    assert_eq!(post(&app, "/api/v1/queue", entry).await.0, 201);
    clock.0.store(100_000, Ordering::SeqCst);
    let listing = get(&app, "/api/v1/jobs").await;
    assert_eq!(ids(&listing), [&job]);
    assert_eq!(listing["jobs"][0]["queued"], true);
    assert!(listing["jobs"][0].get("expires_at").is_none());
}

#[tokio::test]
async fn a_long_list_is_cut_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), Arc::default(), false);
    for _ in 0..100 {
        upload(&app, "demo", "part.gcode").await;
    }
    let listing = get(&app, "/api/v1/jobs").await;
    assert_eq!(
        (ids(&listing).len(), &listing["more"]),
        (100, &json!(false))
    );
    upload(&app, "demo", "part.gcode").await;
    let listing = get(&app, "/api/v1/jobs").await;
    assert_eq!((ids(&listing).len(), &listing["more"]), (100, &json!(true)));
}

#[tokio::test]
async fn the_list_needs_the_login() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), Arc::default(), true);
    let request = Request::get("/api/v1/jobs").body(Body::empty()).unwrap();
    assert_eq!(send(&app, request).await.0, 401);
    let request = Request::get("/api/v1/jobs")
        .header("authorization", "Basic ZHV0Y2htYW46c3ludGhldGlj")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, request).await.0, 200);
}

/// One piece of a file, then nothing more.
struct Stalled(bool);
impl hyper::body::Body for Stalled {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if std::mem::replace(&mut self.0, true) {
            return Poll::Pending;
        }
        let piece = Bytes::from_static(GCODE.as_bytes());
        Poll::Ready(Some(Ok(hyper::body::Frame::data(piece))))
    }
}

#[tokio::test]
async fn an_abandoned_request_leaves_no_folder() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), Arc::default(), false);
    get(&app, "/api/v1/jobs").await;
    let request = Request::post("/api/v1/jobs?printer=demo")
        .header("content-type", "text/x.gcode")
        .body(Body::new(Stalled(false)))
        .unwrap();
    let upload = tokio::spawn(app.clone().oneshot(request));
    until("the folder is made", || folders(dir.path()) == 1).await;
    upload.abort();
    until("the folder is removed", || folders(dir.path()) == 0).await;
}

#[tokio::test]
async fn a_socket_dropped_during_an_upload_leaves_no_folder() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), Arc::default(), false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    let head = format!("POST /api/v1/jobs?printer=demo HTTP/1.1\r\nHost: {address}\r\nContent-Type: text/x.gcode\r\nContent-Length: 100000\r\n\r\nG1 X0\n");
    socket.write_all(head.as_bytes()).await.unwrap();
    until("the folder is made", || folders(dir.path()) == 1).await;
    drop(socket);
    until("the folder is removed", || folders(dir.path()) == 0).await;
    server.abort();
}

/// A folder as a service that was ended mid-upload leaves it.
fn leftover(data: &Path) -> std::path::PathBuf {
    let dir = data.join(new_job_id().unwrap());
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("service-job"), "").unwrap();
    std::fs::write(dir.join("input.gcode"), GCODE).unwrap();
    dir
}

#[tokio::test]
async fn a_new_start_removes_only_leftover_folders() {
    let dir = tempfile::tempdir().unwrap();
    let first = app(dir.path(), Arc::default(), false);
    let job = upload(&first, "demo", "lid.gcode").await;
    drop(first);
    let orphan = leftover(dir.path());
    // Unreadable state: nothing may go.
    std::fs::write(dir.path().join("simulation-1.json"), "{cut").unwrap();
    let second = app(dir.path(), Arc::default(), false);
    get(&second, "/api/v1/jobs").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(orphan.is_dir());
    drop(second);
    std::fs::remove_file(dir.path().join("simulation-1.json")).unwrap();
    let third = app(dir.path(), Arc::default(), false);
    assert_eq!(ids(&get(&third, "/api/v1/jobs").await), [&job]);
    until("the leftover is removed", || !orphan.exists()).await;
    assert!(dir.path().join(&job).join("input.gcode").is_file());
}

fn cli(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn the_jobs_command_lists_them_and_queue_add_takes_an_id() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, FARM).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    // The router starts its watchers on the runtime.
    let entered = runtime.enter();
    let app = app(&data, Arc::default(), false);
    drop(entered);
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let served = app.clone();
    runtime.spawn(async move { axum::serve(listener, served).await.unwrap() });
    let run = |args: &[&str]| {
        let output = cli(&config, args);
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{args:?}: {errors}");
        String::from_utf8(output.stdout).unwrap()
    };
    let jobs = |extra: &[&str]| run(&[&["jobs", "--server", server.as_str()], extra].concat());

    assert_eq!(jobs(&[]), "No jobs are waiting.\n");
    let job = runtime.block_on(upload(&app, "demo", "lid.gcode"));
    let text = jobs(&[]);
    for part in ["lid.gcode", "demo", "ready", "0h01m00s", job.as_str()] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(
        text.contains(&format!("queue --server {server} add --job JOB_ID")),
        "{text}"
    );
    assert_eq!(
        jobs(&["--printer", "second"]),
        "No jobs are waiting for printer second.\n"
    );
    let reply: Value = serde_json::from_str(&jobs(&["--json"])).unwrap();
    assert_eq!(ids(&reply), [&job]);

    let added = run(&["queue", "--server", &server, "add", "--job", &job]);
    assert!(added.contains("Queued lid.gcode for demo"), "{added}");
    let text = jobs(&[]);
    assert!(text.contains("queued"), "{text}");
    assert!(!text.contains("add --job"), "{text}");
    for args in [
        ["queue", "add", "--job", &job, "--printer", "demo"].as_slice(),
        ["queue", "add"].as_slice(),
    ] {
        assert_eq!(cli(&config, args).status.code(), Some(2), "{args:?}");
    }
}
