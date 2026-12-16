//! Runs the real service on a loopback port and sends it signed-in requests.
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

pub(super) struct Service(std::process::Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[allow(dead_code)]
pub(super) async fn start(root: &Path) -> (Service, String) {
    start_config(root, None).await
}
pub(super) async fn start_config(root: &Path, settings: Option<String>) -> (Service, String) {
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
pub(super) async fn request(address: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    request_bytes(
        address,
        method,
        path,
        "application/json",
        body.to_string().into_bytes(),
    )
    .await
}
pub(super) async fn request_bytes(
    address: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: Vec<u8>,
) -> (u16, Value) {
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
            .header("content-type", content_type)
            // Each confirmed action needs a token of its own.
            .header(
                "Plugin-Confirmation",
                dutchman_print::new_job_id().unwrap().repeat(2),
            )
            .body(Full::new(Bytes::from(body)))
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
