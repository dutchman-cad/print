//! Real service recovery using only a simulated printer and loopback HTTP.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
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
    let config = root.join("config.toml");
    std::fs::write(&config, "[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\nexternal_job = \"Part\"\n").unwrap();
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
    let client = address.clone();
    let mut pending = Some(tokio::spawn(async move {
        request(&client, "GET", "/api/v1/printers", Value::Null).await
    }));
    if fifo {
        // Keep the read blocked while another request asks for a Stop challenge.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!pending.as_ref().unwrap().is_finished());
    }
    let stop_client = address.clone();
    let mut stop = Some(tokio::spawn(async move {
        let (code, challenge) = request(
            &stop_client,
            "POST",
            "/api/v1/confirmations",
            json!({"action":"stop","printer":"demo"}),
        )
        .await;
        assert_eq!(code, 201, "{challenge}");
        let body = json!({"confirmation":challenge["id"]});
        let (code, stopped) = request(
            &stop_client,
            "POST",
            "/api/v1/printers/demo/stop",
            body.clone(),
        )
        .await;
        assert_eq!(code, 200, "{stopped}");
        assert_eq!(stopped["state"], "idle");
        body
    }));
    if !fifo {
        let (code, printers) = pending.take().unwrap().await.unwrap();
        assert_eq!(code, 200, "{printers}");
        assert_eq!(printers[0]["controls"], json!(["stop"]));
    }
    let completed_stop = if !fifo {
        Some(stop.take().unwrap().await.unwrap())
    } else {
        None
    };
    // Replace the pathname atomically; release an already-open FIFO separately.
    let repaired = data.join("repaired.json");
    std::fs::write(&repaired, b"{}").unwrap();
    std::fs::rename(&repaired, &jobs).unwrap();
    #[cfg(unix)]
    drop(pipe);
    if let Some(pending) = pending {
        assert_eq!(pending.await.unwrap().0, 200);
    }
    let used = match completed_stop {
        Some(body) => body,
        None => stop.take().unwrap().await.unwrap(),
    };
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
