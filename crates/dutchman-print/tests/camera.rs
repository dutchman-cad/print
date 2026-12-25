//! Synthetic pictures, loopback servers, and simulated printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use dutchman_print::camera::Cameras;
use dutchman_print::config::Config;
use dutchman_print::simulated::{Simulated, WallClock};
use dutchman_print::{router, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tower::ServiceExt as _;

const USER: &str = "camera-private-user";
const PASSWORD: &str = "camera-private-password";
const CAMERA: &str = "/api/v1/printers/demo/camera";
// Synthetic JPEG framing with a comment containing a false EOI, SOF, SOS, stuffed byte,
// restart marker, and real EOI. No hardware image or third-party fixture.
fn jpeg() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xfe, 0, 6, 1, 0xff, 0xd9, 2, 0xff, 0xc0, 0, 11, 8, 0, 1, 0, 1, 1, 1,
        0x11, 0, 0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0x28, 0xff, 0, 0x44, 0xff, 0xd0, 0x53, 0xff,
        0xd9,
    ]
}
fn png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
        out.extend((body.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(body);
        out.extend(crc32fast::hash(&out[start..]).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&[0, 128, 128, 128]).unwrap();
    chunk(&mut out, b"IDAT", &encoder.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}
fn dir() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.lane/camera-tests");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}
fn config(url: &str) -> Config {
    Config::from_text(&format!("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\ncamera_url={url:?}\ncamera_user={USER:?}\ncamera_password={PASSWORD:?}\ncamera_rotate=90\n"), None).unwrap()
}
fn app(config: &Config, root: &Path) -> Router {
    let mut settings = ServerConfig {
        cameras: Cameras::new(config),
        ..Default::default()
    };
    settings.storage.data_dir = root.to_owned();
    settings.storage.min_free = 0;
    router(
        Arc::new(Simulated::new(config.clone(), Arc::new(WallClock)).unwrap()),
        settings,
    )
}
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}
async fn get(app: &Router, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    send(app, Request::get(path).body(Body::empty()).unwrap()).await
}
fn no_secrets(bytes: &[u8], url: &str) {
    let text = String::from_utf8_lossy(bytes);
    for secret in [
        USER.to_owned(),
        PASSWORD.to_owned(),
        url.to_owned(),
        base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}")),
    ] {
        assert!(!text.contains(&secret), "Private camera value was exposed");
    }
}
#[derive(Clone)]
struct Reply {
    status: &'static str,
    headers: String,
    body: Vec<u8>,
    hang: bool,
    bytewise: bool,
}
impl Reply {
    fn image(body: Vec<u8>) -> Self {
        Self {
            status: "200 OK",
            headers: format!(
                "Content-Type: text/plain\r\nContent-Length: {}\r\n",
                body.len()
            ),
            body,
            hang: false,
            bytewise: false,
        }
    }
}
struct Mock {
    url: String,
    hits: Arc<AtomicUsize>,
    arrived: Arc<tokio::sync::Semaphore>,
    closed: Arc<tokio::sync::Semaphore>,
    requests: Arc<Mutex<Vec<String>>>,
    response: Arc<Mutex<Reply>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Mock {
    async fn new(reply: Reply) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/snapshot?source=bed",
            listener.local_addr().unwrap()
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let arrived = Arc::new(tokio::sync::Semaphore::new(0));
        let closed = Arc::new(tokio::sync::Semaphore::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (h, a, c, r) = (
            hits.clone(),
            arrived.clone(),
            closed.clone(),
            requests.clone(),
        );
        let response = Arc::new(Mutex::new(reply));
        let reply = response.clone();
        let task = tokio::spawn(async move {
            let mut children = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    socket = listener.accept() => {
                        let (mut socket, _) = socket.unwrap();
                        let (reply,h,a,c,r) = (reply.lock().unwrap().clone(),h.clone(),a.clone(),c.clone(),r.clone());
                        children.spawn(async move {
                            let mut request = Vec::new();
                            while request.len() < 16384 && !request.ends_with(b"\r\n\r\n") {
                                let Ok(byte) = socket.read_u8().await else { return; };
                                request.push(byte);
                            }
                            r.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                            h.fetch_add(1, Ordering::SeqCst);
                            a.add_permits(1);
                            let headers = format!("HTTP/1.1 {}\r\n{}Connection: close\r\n\r\n", reply.status, reply.headers);
                            if socket.write_all(headers.as_bytes()).await.is_err() { return; }
                            if reply.bytewise {
                                for byte in reply.body { if socket.write_all(&[byte]).await.is_err() { break; } tokio::task::yield_now().await; }
                            } else if socket.write_all(&reply.body).await.is_err() { return; }
                            if reply.hang { let _ = socket.read_u8().await; c.add_permits(1); }
                        });
                    }
                    _ = children.join_next(), if !children.is_empty() => {}
                }
            }
        });
        Self {
            url,
            hits,
            arrived,
            closed,
            requests,
            response,
            task,
        }
    }
    async fn arrived(&self) {
        timeout(Duration::from_secs(2), self.arrived.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }
}

#[tokio::test]
async fn camera_jpeg_png_magic_auth_rotation_and_private_reports() {
    for (bytes, kind) in [(jpeg(), "image/jpeg"), (png(), "image/png")] {
        let mut reply = Reply::image(bytes.clone());
        // Even a multipart header cannot override a directly recognizable image.
        reply.headers = format!(
            "Content-Type: multipart/x-mixed-replace; boundary=wrong\r\nContent-Length: {}\r\n",
            bytes.len()
        );
        let mock = Mock::new(reply).await;
        let cfg = config(&mock.url);
        let root = dir();
        let app = app(&cfg, root.path());
        let (status, headers, body) = get(&app, CAMERA).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], kind);
        assert_eq!(headers["x-camera-rotate"], "90");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(headers["x-camera-age-ms"]
            .to_str()
            .unwrap()
            .parse::<u128>()
            .is_ok());
        assert_eq!(body, bytes);
        let request = mock.requests.lock().unwrap()[0].clone();
        assert!(request.starts_with("GET /snapshot?source=bed HTTP/1.1"));
        assert!(request.contains(&format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"))
        )));
        let (_, _, body) = get(&app, "/api/v1/printers").await;
        no_secrets(&body, &mock.url);
        let reports: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reports[0]["camera"], true);
        assert_eq!(
            reports[0]["needs_clearing"], true,
            "A picture never clears the bed"
        );
        let (status, _, body) = get(&app, "/api/v1/printers/missing/camera").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        no_secrets(&body, &mock.url);
    }
}

#[tokio::test]
async fn camera_stream_closes_after_first_complete_picture_even_with_false_eoi() {
    let mut body = b"--frame\r\nContent-Type: text/plain\r\n\r\n".to_vec();
    body.extend(jpeg());
    body.extend(b"\r\n--frame\r\nContent-Type: image/jpeg\r\n\r\n");
    body.extend(jpeg());
    let mut reply = Reply::image(body);
    reply.headers = "Content-Type: text/plain\r\n".into();
    reply.hang = true;
    reply.bytewise = true;
    let mock = Mock::new(reply).await;
    let root = dir();
    let app = app(&config(&mock.url), root.path());
    let (status, headers, body) = timeout(Duration::from_secs(2), get(&app, CAMERA))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(body, jpeg());
    timeout(Duration::from_secs(2), mock.closed.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
}

#[tokio::test]
async fn camera_wrong_type_too_large_cut_off_bad_crc_and_password_are_private_errors() {
    let mut large = jpeg();
    large.truncate(large.len() - 2);
    large.resize((8 << 20) + 1, 1);
    let mut truncated = png();
    truncated.pop();
    let mut bad_crc = png();
    bad_crc[20] ^= 1;
    let mut cut = Reply::image(jpeg());
    cut.body.truncate(15); // Content-Length still promises the complete JPEG.
    let mut denied = Reply::image(format!("{USER} {PASSWORD}").into_bytes());
    denied.status = "401 Unauthorized";
    for reply in [
        Reply::image(b"<html>not an image</html>".to_vec()),
        Reply::image(large),
        Reply::image(truncated),
        Reply::image(bad_crc),
        cut,
        denied,
    ] {
        let mock = Mock::new(reply).await;
        let root = dir();
        let app = app(&config(&mock.url), root.path());
        let (status, headers, body) = get(&app, CAMERA).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        no_secrets(&body, &mock.url);
        assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn camera_redirect_never_sends_credentials_to_another_host() {
    let target = Mock::new(Reply::image(jpeg())).await;
    let mut reply = Reply::image(Vec::new());
    reply.status = "302 Found";
    // Different hostname and port, both loopback.
    reply.headers = format!(
        "Location: {}\r\nContent-Length: 0\r\n",
        target.url.replace("127.0.0.1", "localhost")
    );
    let source = Mock::new(reply).await;
    let cameras = Cameras::new(&config(&source.url));
    assert!(cameras.picture("demo").await.is_err());
    assert_eq!(source.hits.load(Ordering::SeqCst), 1);
    assert_eq!(target.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn camera_concurrent_requests_do_not_wait_or_duplicate_and_cached_age_grows() {
    let mut reply = Reply::image(Vec::new());
    reply.headers = "Content-Length: 10\r\n".into();
    reply.hang = true;
    let mock = Mock::new(reply).await;
    let cameras = Cameras::new(&config(&mock.url));
    let first = tokio::spawn({
        let cameras = cameras.clone();
        async move { cameras.picture("demo").await }
    });
    mock.arrived().await;
    let second = timeout(Duration::from_millis(200), cameras.picture("demo"))
        .await
        .unwrap();
    assert_eq!(second.err().unwrap().0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
    first.abort();
    let _ = first.await;
    // Cancellation releases the slot but still enforces the one-second attempt limit.
    assert!(cameras.picture("demo").await.is_err());
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);

    let mock = Mock::new(Reply::image(png())).await;
    let cameras = Cameras::new(&config(&mock.url));
    let first = cameras.picture("demo").await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let second = cameras.picture("demo").await.unwrap();
    assert!(second.age_ms() >= 20);
    assert_eq!(first.bytes, second.bytes);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(cameras.picture("demo").await.is_ok());
    assert_eq!(mock.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn camera_five_second_total_deadline_closes_dead_connection() {
    let mut reply = Reply::image(Vec::new());
    reply.headers = "Content-Length: 10\r\n".into();
    reply.hang = true;
    let mock = Mock::new(reply).await;
    let cameras = Cameras::new(&config(&mock.url));
    let began = tokio::time::Instant::now();
    assert!(timeout(Duration::from_secs(6), cameras.picture("demo"))
        .await
        .unwrap()
        .is_err());
    assert!(began.elapsed() >= Duration::from_secs(4));
    timeout(Duration::from_secs(1), mock.closed.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
}

#[tokio::test]
async fn camera_hang_does_not_delay_status_stop_or_shutdown() {
    let mut reply = Reply::image(Vec::new());
    reply.headers = "Content-Length: 10\r\n".into();
    reply.hang = true;
    let mock = Mock::new(reply).await;
    let mut cfg = config(&mock.url);
    cfg.printers[0].external_job = Some("Synthetic outside job".into());
    let root = dir();
    let app = app(&cfg, root.path());
    let first = tokio::spawn({
        let app = app.clone();
        async move { get(&app, CAMERA).await }
    });
    mock.arrived().await;
    let (status, _, body) = timeout(Duration::from_secs(1), get(&app, "/api/v1/printers"))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    no_secrets(&body, &mock.url);
    let challenge = Request::post("/api/v1/confirmations")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"action":"stop","printer":"demo"}).to_string(),
        ))
        .unwrap();
    let (status, _, body) = timeout(Duration::from_secs(1), send(&app, challenge))
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let challenge: Value = serde_json::from_slice(&body).unwrap();
    let stop = Request::post(format!(
        "/api/v1/printers/demo/stop?confirmation={}",
        challenge["id"].as_str().unwrap()
    ))
    .header("Plugin-Confirmation", "a".repeat(64))
    .body(Body::empty())
    .unwrap();
    let (status, _, body) = timeout(Duration::from_secs(1), send(&app, stop))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    no_secrets(&body, &mock.url);
    assert!(
        !first.is_finished(),
        "Camera must still be hanging while Stop completes"
    );
    first.abort();
    let _ = first.await;

    // The actual service cancels camera handlers before draining confirmed machine actions.
    let root = dir();
    let app = app_for_shutdown(&cfg, root.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let backend = Arc::new(Simulated::new(cfg, Arc::new(WallClock)).unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(async move {
        dutchman_print::service::serve_until(listener, app, backend.as_ref(), async {
            let _ = stopped.await;
        })
        .await
    });
    let mut socket = TcpStream::connect(address).await.unwrap();
    socket
        .write_all(
            format!("GET {CAMERA} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    mock.arrived().await;
    stop.send(()).unwrap();
    timeout(Duration::from_secs(1), service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
fn app_for_shutdown(config: &Config, root: &Path) -> Router {
    app(config, root)
}

async fn cli(path: &Path, args: &[&str]) -> std::process::Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(path)
        .args(args)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}
fn private_file(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
#[tokio::test]
async fn camera_cli_output_is_private_and_overwrite_requires_force() {
    let mock = Mock::new(Reply::image(jpeg())).await;
    let root = dir();
    let cfg = root.path().join("config.toml");
    let output = root.path().join("bed.jpg");
    private_file(&cfg, &format!("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\ncamera_url={:?}\ncamera_user={USER:?}\ncamera_password={PASSWORD:?}\n", mock.url));
    for force in [false, false, true] {
        let mut args = vec!["camera", "demo", "--output", output.to_str().unwrap()];
        if force {
            args.push("--force");
        }
        let existed = output.exists();
        let result = cli(&cfg, &args).await;
        assert_eq!(
            result.status.success(),
            !existed || force,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        no_secrets(&result.stdout, &mock.url);
        no_secrets(&result.stderr, &mock.url);
        assert_eq!(std::fs::read(&output).unwrap(), jpeg());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    for args in [
        vec!["config-check", "--json"],
        vec!["config-check"],
        vec!["printers", "--json"],
    ] {
        let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&cfg)
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        no_secrets(&result.stdout, &mock.url);
        no_secrets(&result.stderr, &mock.url);
    }
}

#[tokio::test]
async fn camera_init_and_add_write_url_without_connecting_or_showing_it() {
    let mock = Mock::new(Reply::image(jpeg())).await;
    let root = dir();
    let path = root.path().join("init.toml");
    for (id, add) in [("first", false), ("second", true)] {
        let mut args = vec![
            "init",
            "--kind",
            "simulated",
            "--id",
            id,
            "--name",
            "Demo",
            "--model",
            "Synthetic",
            "--camera-url",
            &mock.url,
            "--output",
            path.to_str().unwrap(),
        ];
        if add {
            args.push("--add");
        }
        let result = cli(&path, &args).await;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        no_secrets(&result.stdout, &mock.url);
        no_secrets(&result.stderr, &mock.url);
    }
    let cfg = Config::load(&path).unwrap();
    assert_eq!(cfg.printers.len(), 2);
    for p in cfg.printers {
        assert_eq!(p.camera_url.as_deref(), Some(mock.url.as_str()));
    }
    assert_eq!(mock.hits.load(Ordering::SeqCst), 0);
}

#[test]
fn camera_config_rejects_bad_urls_rotation_credentials_and_proxy_policy_without_values() {
    let base =
        "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\n";
    for setting in [
        format!("camera_url='http://{USER}:{PASSWORD}@127.0.0.1/picture'"),
        "camera_url='file:///picture'".into(),
        "camera_url='http://127.0.0.1:0/picture'".into(),
        "camera_url='http://127.0.0.1/picture#fragment'".into(),
        "camera_rotate=45".into(),
        "camera_rotate='private'".into(),
        format!("camera_user='{USER}'"),
        format!("camera_url='http://127.0.0.1/picture'\ncamera_password='{PASSWORD}'"),
    ] {
        let message = Config::from_text(&format!("{base}{setting}\n"), None)
            .err()
            .unwrap();
        no_secrets(message.as_bytes(), "http://127.0.0.1/picture");
    }
    let mut cfg = config("http://127.0.0.1/picture");
    cfg.printers[0].proxy = Some("http://127.0.0.1:3128".into());
    assert!(dutchman_print::camera::validate(&cfg.printers[0]).is_err());
    cfg.printers[0].kind = Some("prusalink".into());
    assert!(dutchman_print::camera::validate(&cfg.printers[0]).is_ok());
}

#[tokio::test]
async fn camera_requires_service_authentication_and_works_with_damaged_job_files() {
    let mock = Mock::new(Reply::image(png())).await;
    let cfg = config(&mock.url);
    let root = dir();
    // Camera storage does not exist; damaged unrelated state must not gate a picture.
    private_file(&root.path().join("jobs.json"), "damaged synthetic job file");
    let mut settings = ServerConfig {
        cameras: Cameras::new(&cfg),
        login: Some(("service-viewer".into(), "service-private-login".into())),
        ..Default::default()
    };
    settings.storage.data_dir = root.path().to_owned();
    settings.storage.min_free = 0;
    let app = router(
        Arc::new(Simulated::new(cfg, Arc::new(WallClock)).unwrap()),
        settings,
    );
    let (status, _, body) = get(&app, CAMERA).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    no_secrets(&body, &mock.url);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 0);
    let request = Request::get(CAMERA)
        .header(
            header::AUTHORIZATION,
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode("service-viewer:service-private-login")
            ),
        )
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png());
}

#[tokio::test]
async fn camera_hanging_refresh_returns_old_picture_and_other_printer_stays_independent() {
    let mut mock = Mock::new(Reply::image(png())).await;
    let other = Mock::new(Reply::image(jpeg())).await;
    let mut cfg = config(&mock.url);
    let mut second = cfg.printers[0].clone();
    second.id = "second".into();
    second.camera_url = Some(other.url.clone());
    cfg.printers.push(second);
    let cameras = Cameras::new(&cfg);
    let original = cameras.picture("demo").await.unwrap();
    mock.arrived().await;
    let mut reply = Reply::image(Vec::new());
    reply.headers = "Content-Length: 10\r\n".into();
    reply.hang = true;
    *mock.response.lock().unwrap() = reply;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let refresh = tokio::spawn({
        let cameras = cameras.clone();
        async move { cameras.picture("demo").await }
    });
    mock.arrived().await;
    let cached = timeout(Duration::from_millis(200), cameras.picture("demo"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.bytes, original.bytes);
    assert!(cached.age_ms() >= 1000);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 2);
    let fresh = timeout(Duration::from_secs(1), cameras.picture("second"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fresh.bytes, jpeg());
    assert!(!refresh.is_finished());
    refresh.abort();
    let _ = refresh.await;
    mock.task.abort();
    let _ = (&mut mock.task).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let stale = cameras.picture("demo").await.unwrap();
    assert_eq!(stale.bytes, original.bytes);
    assert!(stale.age_ms() >= 2000);
}
