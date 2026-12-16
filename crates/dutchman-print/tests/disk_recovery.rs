//! Real service recovery using only a simulated printer and loopback HTTP.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[cfg(unix)]
#[path = "helpers/controls.rs"]
mod controls;
#[cfg(unix)]
#[path = "helpers/moonraker.rs"]
mod fake;
#[cfg(unix)]
#[path = "helpers/ipv6.rs"]
mod ipv6;
use axum::body::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{
    io::BufRead as _,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

struct Service(std::process::Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
async fn start(root: &Path) -> (Service, String) {
    start_config(root, None).await
}
async fn start_config(root: &Path, settings: Option<String>) -> (Service, String) {
    let config = root.join("config.toml");
    std::fs::write(&config, settings.unwrap_or_else(|| "[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\nexternal_job = \"Part\"\n".to_owned())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut child = Service(
        Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(config)
            .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(root.join("data"))
            .env("DUTCHMAN_PRINT_USER", "test")
            .env("DUTCHMAN_PRINT_PASSWORD", "synthetic-password")
            .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stderr);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
        // Drain subsequent messages so the child never blocks on its log pipe.
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    });
    let line = tokio::time::timeout(Duration::from_secs(60), rx)
        .await
        .unwrap()
        .unwrap();
    let address = line
        .trim()
        .strip_prefix("dutchman-print: listening on http://")
        .unwrap()
        .to_owned();
    assert!(address.starts_with("127.0.0.1:"));
    (child, address)
}
async fn request(address: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    use base64::Engine as _;
    tokio::time::timeout(Duration::from_secs(60), async {
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        let driver = tokio::spawn(connection);
        let request = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", address)
            .header(
                "authorization",
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode("test:synthetic-password")
                ),
            )
            .header("content-type", "application/json")
            .header("Plugin-Confirmation", "0123456789abcdef".repeat(4))
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        drop(sender);
        driver.await.unwrap().unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    })
    .await
    .unwrap()
}
async fn recover(fifo: bool) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let jobs = data.join("jobs.json");
    #[cfg(unix)]
    let pipe = if fifo {
        assert!(Command::new("mkfifo")
            .arg(&jobs)
            .status()
            .unwrap()
            .success());
        Some(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&jobs)
                .unwrap(),
        )
    } else {
        None
    };
    if !fifo {
        std::fs::write(&jobs, b"{damaged").unwrap();
    }
    let (_service, address) = start(dir.path()).await;
    // Requests that need the saved files queue up behind a stuck read, as a busy screen would.
    let waiting: Vec<_> = (0..if fifo { 12 } else { 0 })
        .map(|_| {
            let client = address.clone();
            tokio::spawn(async move { request(&client, "GET", "/api/v1/queue", Value::Null).await })
        })
        .collect();
    let began = std::time::Instant::now();
    let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["controls"], json!(["stop"]));
    let stop = json!({"action":"stop","printer":"demo"});
    let (code, challenge) = request(&address, "POST", "/api/v1/confirmations", stop).await;
    assert_eq!(code, 201, "{challenge}");
    let used = json!({"confirmation":challenge["id"]});
    let path = "/api/v1/printers/demo/stop";
    let (code, stopped) = request(&address, "POST", path, used.clone()).await;
    assert_eq!(code, 200, "{stopped}");
    assert_eq!(stopped["state"], "idle");
    // Three requests of about a second each; waiting in line would take over half a minute.
    assert!(began.elapsed() < Duration::from_secs(20));
    // Replace the pathname atomically; release an already-open FIFO separately.
    let repaired = data.join("repaired.json");
    std::fs::write(&repaired, b"{}").unwrap();
    std::fs::rename(&repaired, &jobs).unwrap();
    #[cfg(unix)]
    drop(pipe);
    for request in waiting {
        request.await.unwrap();
    }
    // The same service reads the repaired file; no restart is needed.
    let (code, queue) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{queue}");
    let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["state"], "idle");
    assert_ne!(printers[0]["controls"], json!(["stop"]));
    let (code, clear) = request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"clear","printer":"demo"}),
    )
    .await;
    assert_eq!(code, 201, "{clear}");
    let (code, replay) = request(&address, "POST", "/api/v1/printers/demo/stop", used).await;
    assert!((400..500).contains(&code), "{code}: {replay}");
    assert_eq!(
        request(&address, "GET", "/api/v1/printers", Value::Null)
            .await
            .1[0]["state"],
        "idle"
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_recovers_after_damaged_jobs_are_repaired() {
    recover(false).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_recovers_after_jobs_fifo_is_replaced() {
    recover(true).await;
}

/// Exercise the executable, including authentication, initialization and durable confirmations.
#[cfg(unix)]
async fn moonraker_fifo(file: &str, repaired: Value) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let path = data.join(file);
    assert!(Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    // Keep the read open but never supply bytes. Closing this after replacement also
    // releases any already-open reader, without leaving a writer thread behind.
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let printer = fake::Fake::new().await;
    {
        let mut machine = printer.shared.machine.lock().await;
        machine.state = "printing".into();
        machine.name = "synthetic.gcode".into();
    }
    let settings = format!(
        "[backend]\nkind='printers'\n[[printers]]\nkind='moonraker'\nid='test'\nname='Synthetic'\nmodel='Synthetic'\napi_key='secret'\nurl={}\n",
        serde_json::to_string(&printer.url).unwrap()
    );
    let (_service, address) = start_config(dir.path(), Some(settings)).await;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(13));
    let waiting: Vec<_> = (0..12)
        .map(|_| {
            let address = address.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                // Unlike Stop, Pause must read durable confirmations. For the other
                // files this request first waits for normal service initialization.
                request(
                    &address,
                    "POST",
                    "/api/v1/confirmations",
                    json!({"action":"pause","printer":"test"}),
                )
                .await
            })
        })
        .collect();
    barrier.wait().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        waiting.iter().all(|request| !request.is_finished()),
        "{file}: competing requests must still be waiting"
    );
    let began = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(20), async {
        let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
        assert_eq!(code, 200, "{file}: {printers}");
        assert_eq!(printers[0]["state"], "printing");
        let (code, challenge) = request(
            &address,
            "POST",
            "/api/v1/confirmations",
            json!({"action":"stop","printer":"test"}),
        )
        .await;
        assert_eq!(code, 201, "{file}: {challenge}");
        let (code, stopped) = request(
            &address,
            "POST",
            "/api/v1/printers/test/stop",
            json!({"confirmation":challenge["id"]}),
        )
        .await;
        assert_eq!(code, 200, "{file}: {stopped}");
        assert_eq!(printer.commands().await, vec!["/printer/print/cancel"]);
    })
    .await
    .unwrap();
    assert!(began.elapsed() < Duration::from_secs(20), "{file}");

    let replacement = data.join("replacement.json");
    std::fs::write(&replacement, serde_json::to_vec(&repaired).unwrap()).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    drop(pipe);
    for pending in waiting {
        pending.await.unwrap();
    }
    // A normal route requires successful initialization of all saved files. A
    // non-Stop confirmation additionally requires loading the durable ledger.
    let (code, queue) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{file}: {queue}");
    let (code, clear) = request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"clear","printer":"test"}),
    )
    .await;
    assert_eq!(code, 201, "{file}: {clear}");
    let ledger: Value =
        serde_json::from_slice(&std::fs::read(data.join("confirmations.json")).unwrap()).unwrap();
    assert!(
        ledger["challenges"]
            .get(clear["id"].as_str().unwrap())
            .is_some(),
        "{file}: repaired ledger must save new confirmations"
    );
    assert_eq!(printer.commands().await, vec!["/printer/print/cancel"]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_saved_fifo_is_replaced() {
    moonraker_fifo("saved.json", json!({})).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_queue_fifo_is_replaced() {
    moonraker_fifo("queue.json", json!([])).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_safety_fifo_is_replaced() {
    moonraker_fifo("safety.json", json!({"reviews":{}})).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_confirmations_fifo_is_replaced() {
    moonraker_fifo("confirmations.json", json!({"challenges":{},"headers":{}})).await;
}
