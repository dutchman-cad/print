use super::*;
use crate::backend::{Backend, Estimate, Job, Options, Printer, Reply};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt as _;

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("settings/config.toml");
    let data = root.path().join("data");
    (root, config, data)
}

#[test]
fn first_open_creates_private_config_and_data_and_leaves_existing_files_untouched() {
    let (_root, path, data) = fixture();
    files::private_dir(&data).unwrap();
    let first = files::config(&path, true).unwrap();
    assert_eq!(first.printers[0].name, "Try it out (simulated)");
    assert_eq!(first.backend.kind, "simulated");
    let before = std::fs::read(&path).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let data_modified = std::fs::metadata(&data).unwrap().modified().unwrap();
    files::private_dir(&data).unwrap();
    files::config(&path, true).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(
        std::fs::metadata(&data).unwrap().modified().unwrap(),
        data_modified
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for folder in [&data, &path.parent().unwrap().to_path_buf()] {
            assert_eq!(
                std::fs::metadata(folder).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }
    std::fs::write(&path, format!("# My settings\n{}", files::DEMO)).unwrap();
    let original = std::fs::read(&path).unwrap();
    files::config(&path, false).unwrap();
    files::config(&path, true).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
    std::fs::write(&path, "damaged config").unwrap();
    assert!(files::config(&path, true).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "damaged config");
}

#[test]
fn explicit_missing_config_is_not_created_and_error_page_escapes_paths() {
    let (_root, path, data) = fixture();
    assert!(files::config(&path, false).is_err());
    assert!(!path.exists());
    let message = "Cannot read /settings/<script>alert('x')</script>. Check this file.";
    let error = files::error_page(&data, message).unwrap();
    let html = std::fs::read_to_string(&error).unwrap();
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
    assert!(html.contains("Check this file."));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(error).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        browser::file_url(std::path::Path::new("/data/a #<script>.html")),
        "file:///data/a%20%23%3Cscript%3E.html"
    );
}

struct Observed {
    inner: crate::simulated::Simulated,
    actions: AtomicUsize,
    hold_stop: std::sync::atomic::AtomicBool,
    stopping: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl Backend for Observed {
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        job: &'a str,
        input: &'a std::path::Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        self.inner.prepare(job, input, printer, options)
    }
    fn start<'a>(&'a self, job: &'a str) -> Reply<'a, Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.start(job)
    }
    fn cancel<'a>(&'a self, job: &'a str) -> Reply<'a, Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.cancel(job)
    }
    fn pause<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.pause(printer)
    }
    fn resume<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.resume(printer)
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            if self.hold_stop.load(Ordering::SeqCst) {
                self.stopping.notify_one();
                self.release.notified().await;
            }
            self.actions.fetch_add(1, Ordering::SeqCst);
            self.inner.stop(printer, identity, name, path).await
        })
    }
    fn job<'a>(&'a self, job: &'a str) -> Reply<'a, Job> {
        self.inner.job(job)
    }
    fn forget<'a>(&'a self, job: &'a str) -> Reply<'a, ()> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        self.inner.forget(job)
    }
    fn shutdown(&self) -> Reply<'_, ()> {
        self.inner.shutdown()
    }
}

fn router(data: PathBuf, session: Option<Arc<Session>>) -> (axum::Router, Arc<Observed>) {
    files::private_dir(&data).unwrap();
    let config: crate::config::Config =
        toml::from_str(&format!("{}external_job = 'Still printing'\n", files::DEMO)).unwrap();
    let backend = Arc::new(Observed {
        inner: crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
            .unwrap(),
        actions: AtomicUsize::new(0),
        hold_stop: std::sync::atomic::AtomicBool::new(false),
        stopping: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let mut settings = crate::ServerConfig {
        app: session,
        ..Default::default()
    };
    settings.storage.data_dir = data;
    (crate::router(backend.clone(), settings), backend)
}

fn quit_request(origin: &str, proof: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/app/quit")
        .header("host", "127.0.0.1:8730")
        .header("origin", origin);
    if proof {
        request = request.header("x-dutchman-print-app", "quit");
    }
    request.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn quit_preserves_live_simulated_print_and_refuses_other_origin_or_missing_proof() {
    let root = tempfile::tempdir().unwrap();
    let (session, receiver) = Session::new(None, "a".repeat(32));
    let (app, backend) = router(root.path().join("data"), Some(session));
    for request in [
        quit_request("http://other.example", true),
        quit_request("http://127.0.0.1:8730", false),
    ] {
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert!(!*receiver.borrow());
    }
    let response = app
        .oneshot(quit_request("http://127.0.0.1:8730", true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(*receiver.borrow());
    let printers = backend.printers().await.unwrap();
    assert_eq!(printers[0].state, crate::backend::PrinterState::Printing);
    assert_eq!(printers[0].job_name.as_deref(), Some("Still printing"));
    backend.shutdown().await.unwrap();
    assert_eq!(backend.actions.load(Ordering::SeqCst), 0);
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        crate::backend::PrinterState::Printing
    );
}

#[tokio::test]
async fn quit_refuses_while_an_action_is_pending_and_serve_has_no_quit_route() {
    let root = tempfile::tempdir().unwrap();
    let (session, receiver) = Session::new(None, "a".repeat(32));
    let (app, _) = router(root.path().join("app"), Some(session.clone()));
    let action = session.enter();
    assert_eq!(
        app.clone()
            .oneshot(quit_request("http://127.0.0.1:8730", true))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(!*receiver.borrow());
    drop(action);
    for method in ["GET", "PUT", "DELETE"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri("/app/quit")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
    let (serve, _) = router(root.path().join("serve"), None);
    assert_eq!(
        serve
            .oneshot(quit_request("http://127.0.0.1:8730", true))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn quit_does_not_interrupt_or_block_an_accepted_stop() {
    let root = tempfile::tempdir().unwrap();
    let (session, receiver) = Session::new(None, "a".repeat(32));
    let (app, backend) = router(root.path().join("app"), Some(session));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"stop","printer":"try-it-out"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let challenge: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65_536)
            .await
            .unwrap(),
    )
    .unwrap();
    backend.hold_stop.store(true, Ordering::SeqCst);
    let request = Request::builder()
        .method("POST")
        .uri(format!(
            "/api/v1/printers/try-it-out/stop?confirmation={}",
            challenge["id"].as_str().unwrap()
        ))
        .header("plugin-confirmation", "a".repeat(64))
        .body(Body::empty())
        .unwrap();
    let dispatch = tokio::spawn(app.clone().oneshot(request));
    tokio::time::timeout(Duration::from_secs(3), backend.stopping.notified())
        .await
        .unwrap();
    let response = app
        .clone()
        .oneshot(quit_request("http://127.0.0.1:8730", true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(!*receiver.borrow());
    backend.release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), dispatch)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(backend.actions.load(Ordering::SeqCst), 1);
    assert_eq!(
        app.oneshot(quit_request("http://127.0.0.1:8730", true))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(backend.actions.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn app_page_has_private_safe_setup_about_icon_and_quit() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("<script>.toml");
    let (session, _) = Session::new(Some(path), "a".repeat(32));
    let (app, _) = router(root.path().join("app"), Some(session));
    let response = app
        .clone()
        .oneshot(Request::builder().uri("/farm").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(response.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("script-src 'self'"));
    let html = String::from_utf8(
        axum::body::to_bytes(response.into_body(), 100_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    for fact in [
        "<title>Dutchman Print</title>",
        "Apache License 2.0",
        env!("CARGO_PKG_VERSION"),
        "Add your own printer",
        "init --force",
        "&lt;script&gt;.toml",
        "Prints already running go on.",
        "icon.png",
        "app.js",
        "sends nothing to Dutchman",
    ] {
        assert!(html.contains(fact), "{fact}");
    }
    assert!(!html.contains("<script>.toml"));
    for (route, kind) in [
        ("/icon.png", "image/png"),
        ("/notices", "text/plain; charset=utf-8"),
        ("/app.js", "text/javascript; charset=utf-8"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], kind);
    }
}

// Ephemeral loopback ranges keep these tests independent of a developer's services.
async fn available_pair() -> (tokio::net::TcpListener, u16) {
    for _ in 0..100 {
        let first = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = first.local_addr().unwrap().port();
        if let Some(next) = port.checked_add(1) {
            if let Ok(second) = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, next)).await {
                drop(second);
                return (first, port);
            }
        }
    }
    panic!("No adjacent ephemeral ports available");
}

async fn stop(opened: Opened) {
    let mut socket = tokio::net::TcpStream::connect(opened.address)
        .await
        .unwrap();
    socket.write_all(format!("POST /app/quit HTTP/1.1\r\nHost: {}\r\nX-Dutchman-Print-App: quit\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", opened.address).as_bytes()).await.unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    tokio::time::timeout(Duration::from_secs(10), opened.server.unwrap())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn stranger_port_is_skipped_second_open_finds_service_and_two_opens_share_one_owner() {
    let (_root, path, data) = fixture();
    files::config(&path, true).unwrap();
    let before = std::fs::read(&path).unwrap();
    let (stranger, port) = available_pair().await;
    // A stranger even claiming the right service under a non-200 status is not Print.
    let stranger_task = tokio::spawn(async move {
        loop {
            let (mut socket, _) = stranger.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0; 2048];
                let _ = socket.read(&mut request).await;
                let body = r#"{"service":"dutchman-print","api":1}"#;
                let _ = socket.write_all(format!("HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    let (first, second) = tokio::join!(
        start(Some(path.clone()), data.clone(), port),
        start(Some(path.clone()), data.clone(), port)
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.address, second.address);
    assert_eq!(first.address.port(), port + 1);
    assert_ne!(first.server.is_some(), second.server.is_some());
    let id = files::app_id(&data).unwrap();
    assert!(
        matches!(look(first.address).await, Some(Found::App { id: found, version })
        if found == id && version == env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    // A stale or hostile address file has no effect: discovery only asks fixed loopback ports.
    std::fs::write(data.join("app-address"), "http://other.example/").unwrap();
    let third = start(Some(path), data, port).await.unwrap();
    assert!(third.server.is_none());
    assert_eq!(third.address, first.address);
    stop(if first.server.is_some() {
        first
    } else {
        second
    })
    .await;
    stranger_task.abort();
}

#[tokio::test]
async fn no_free_port_reports_the_problem_and_preserves_config() {
    let (_root, path, data) = fixture();
    files::config(&path, true).unwrap();
    let original = std::fs::read(&path).unwrap();
    // The last port has no next one. Held here, or already by something else.
    let _held = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, u16::MAX)).await;
    let error = start(Some(path.clone()), data, u16::MAX)
        .await
        .err()
        .unwrap();
    assert!(error.contains("ports 65535 through 65535"));
    assert!(error.contains("Close another local service"));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

/// Answers every health question with one body, and counts requests to quit.
async fn pretend(body: &'static str, quit_status: &'static str) -> (SocketAddr, Arc<AtomicUsize>) {
    let (listener, _) = available_pair().await;
    let address = listener.local_addr().unwrap();
    let quits = Arc::new(AtomicUsize::new(0));
    let counted = quits.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let read = socket.read(&mut request).await.unwrap_or(0);
            let asked_to_quit = request[..read].starts_with(b"POST /app/quit ");
            if asked_to_quit {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            let status = if asked_to_quit { quit_status } else { "200 OK" };
            let _ = socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            if asked_to_quit && quit_status == "200 OK" {
                return;
            }
        }
    });
    (address, quits)
}

#[tokio::test]
async fn another_persons_app_is_neither_shown_nor_quit() {
    let (_root, path, data) = fixture();
    files::config(&path, true).unwrap();
    let (other, quits) = pretend(
        r#"{"service":"dutchman-print","api":1,"app":"0123456789abcdef0123456789abcdef","version":"0.0.1"}"#,
        "200 OK",
    )
    .await;
    // Nothing is running for a folder without an id, nor for one with its own id.
    assert_eq!(
        quit(Some(data.clone()), other.port()).await.unwrap(),
        Quit::Done
    );
    let opened = start(Some(path), data.clone(), other.port()).await.unwrap();
    assert!(opened.server.is_some());
    assert_ne!(opened.address, other);
    assert_eq!(quit(Some(data), other.port()).await.unwrap(), Quit::Done);
    tokio::time::timeout(Duration::from_secs(10), opened.server.unwrap())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(quits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_serve_is_shown_and_never_quit() {
    let (_root, path, data) = fixture();
    let (serve, quits) = pretend(r#"{"service":"dutchman-print","api":1}"#, "200 OK").await;
    let opened = start(Some(path.clone()), data.clone(), serve.port())
        .await
        .unwrap();
    assert!(opened.server.is_none());
    assert_eq!(opened.address, serve);
    assert!(!path.exists());
    assert_eq!(quit(Some(data), serve.port()).await.unwrap(), Quit::Done);
    assert_eq!(quits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_app_left_by_an_update_is_replaced_unless_it_is_busy() {
    let (_root, path, data) = fixture();
    files::config(&path, true).unwrap();
    files::private_dir(&data).unwrap();
    let old = r#"{"service":"dutchman-print","api":1,"app":"0123456789abcdef0123456789abcdef","version":"0.0.1"}"#;
    files::new_file(&data.join("app.id"), "0123456789abcdef0123456789abcdef").unwrap();

    let (address, quits) = pretend(old, "409 Conflict").await;
    assert_eq!(
        quit_at(address, Duration::from_millis(500)).await,
        Quit::Busy
    );
    assert!(quits.load(Ordering::SeqCst) > 0);

    let (address, quits) = pretend(old, "200 OK").await;
    let opened = start(Some(path), data, address.port()).await.unwrap();
    assert_eq!(quits.load(Ordering::SeqCst), 1);
    assert!(opened.server.is_some());
    stop(opened).await;
}

#[test]
fn a_damaged_app_id_is_replaced_and_a_good_one_is_kept() {
    let (_root, _path, data) = fixture();
    files::private_dir(&data).unwrap();
    assert_eq!(files::app_id(&data), None);
    let first = files::make_app_id(&data).unwrap();
    assert_eq!(files::make_app_id(&data).unwrap(), first);
    std::fs::write(data.join("app.id"), "<script>").unwrap();
    assert_eq!(files::app_id(&data), None);
    let second = files::make_app_id(&data).unwrap();
    assert_eq!(second.len(), 32);
    assert_ne!(first, second);
}

#[test]
fn every_production_child_launch_hides_its_windows_console() {
    // Scan the production part, including the actual launch rather than just a constructor.
    for (name, source, launch) in [
        ("slicer", include_str!("../slicer.rs"), ".spawn()"),
        ("notify", include_str!("../notify.rs"), "command.spawn()"),
        ("browser", include_str!("browser.rs"), "command.status()"),
        ("app", include_str!("mod.rs"), "command.spawn()"),
    ] {
        // `mod tests;` at the top of a file only names another file: the code goes on after it.
        let source = source.replace("\n#[cfg(test)]\nmod tests;\n", "\n");
        let production = source.split("\n#[cfg(test)]\n").next().unwrap();
        let mut launches = 0;
        for (before, _) in production.match_indices(launch) {
            let prefix = &production[..before];
            let recent = prefix.lines().rev().take(18).collect::<Vec<_>>().join("\n");
            assert!(
                recent.contains("#[cfg(windows)]"),
                "{name}: unguarded Windows launch"
            );
            assert!(
                recent.contains("creation_flags(0x0800_0000)"),
                "{name}: launch without CREATE_NO_WINDOW"
            );
            launches += 1;
        }
        assert_eq!(launches, 1, "Review new process launch sites in {name}");
    }
    let icon = include_str!("../bin/dutchman-print-app.rs");
    assert!(icon.contains("#![cfg_attr(windows, windows_subsystem = \"windows\")]"));
}

#[test]
fn app_quit_page_script_uses_a_synthetic_dom() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app/page.test.js");
    let mut command = std::process::Command::new("node");
    command.arg("--test").arg(file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    match command.output() {
        Ok(output) => assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Node.js is not installed, so the app page's script tests did not run.");
        }
        Err(error) => panic!("Cannot test the app page script: {error}"),
    }
}

#[tokio::test]
async fn ports_that_never_answer_cost_one_wait_and_not_ten() {
    let mut silent = Vec::new();
    for _ in 0..50 {
        silent.clear();
        let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = first.local_addr().unwrap().port();
        silent.push(first);
        for port in super::ports(port).skip(1) {
            if let Ok(next) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                silent.push(next);
            }
        }
        if silent.len() == 10 {
            break;
        }
    }
    assert_eq!(silent.len(), 10, "no ten free ports in a row");
    let first = silent[0].local_addr().unwrap().port();
    let before = std::time::Instant::now();
    let found = super::look_at_all(first).await;
    let took = before.elapsed();
    assert!(found.iter().all(|(_, found)| found.is_none()));
    let order: Vec<u16> = found.iter().map(|(address, _)| address.port()).collect();
    assert_eq!(order, super::ports(first).collect::<Vec<_>>());
    // One after the other this is five seconds.
    assert!(took < Duration::from_secs(3), "took {took:?}");
}
