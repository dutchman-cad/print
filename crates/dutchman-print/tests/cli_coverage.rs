//! CLI regression tests using private storage and empty fleets only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use std::path::Path;
use std::process::{Command, Output, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

fn config(root: &Path, backend: &str) -> std::path::PathBuf {
    let path = root.join("config.toml");
    std::fs::write(&path, format!("[backend]\nkind = \"{backend}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}
fn cli(root: &Path, config: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    c.arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(root.join("data"));
    c.env_remove("DUTCHMAN_PRINT_PASSWORD").stdin(Stdio::null());
    c
}
fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
#[test]
fn stored_lists_and_history_formats_for_both_backends() {
    for backend in ["simulated", "printers"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), backend);
        std::fs::create_dir(root.path().join("data")).unwrap();
        assert_eq!(
            success(
                cli(root.path(), &cfg)
                    .args(["printers", "--json"])
                    .output()
                    .unwrap()
            )
            .trim(),
            "[]"
        );
        let text = success(cli(root.path(), &cfg).arg("printers").output().unwrap());
        assert!(!text.contains("offline"));
        let summary: serde_json::Value = serde_json::from_str(&success(
            cli(root.path(), &cfg)
                .args(["history", "--summary", "--json"])
                .output()
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(summary["printers"], serde_json::json!([]));
        assert_eq!(summary["total"]["ran"], 0);
        let table = success(
            cli(root.path(), &cfg)
                .args(["history", "--summary"])
                .output()
                .unwrap(),
        );
        assert!(!table.is_empty());
        let csv = success(
            cli(root.path(), &cfg)
                .args(["history", "--csv"])
                .output()
                .unwrap(),
        );
        assert_eq!(csv.lines().count(), 1);
        assert!(csv.starts_with("printer,printer_kind,"));
        let out = cli(root.path(), &cfg)
            .args(["history", "--summary", "--limit", "1"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), "dutchman-print: A summary covers every outcome and record; drop --outcome and --limit.");
        assert!(std::fs::read_dir(root.path().join("data"))
            .unwrap()
            .any(|e| e.unwrap().path().extension().is_some_and(|x| x == "json")));
    }
}

// SIGTERM exercises the same graceful stop path used by service managers.
#[cfg(unix)]
#[tokio::test]
async fn servers_authenticate_and_release_their_locks_on_termination() {
    for backend in ["simulated", "printers"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), backend);
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let password = format!("synthetic-{}", std::process::id());
        let mut child = cli(root.path(), &cfg)
            .args(["serve", "--listen", &address.to_string()])
            .env("DUTCHMAN_PRINT_PASSWORD", &password)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(response) = request(address, None).await {
                assert!(response.starts_with("HTTP/1.1 401"), "{response}");
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("local server did not become ready");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        use base64::Engine as _;
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("dutchman:{password}"));
        let response = request(address, Some(&auth)).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.ends_with("[]"), "{response}");
        let second = cli(root.path(), &cfg)
            .args(["serve", "--listen", &address.to_string()])
            .output()
            .unwrap();
        assert!(!second.status.success());
        assert_eq!(String::from_utf8(second.stderr).unwrap().trim(), "dutchman-print: Another server is using this data folder. Stop it first; remove serve.lock only after it has stopped.");
        assert!(Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("server did not stop gracefully");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!root.path().join("data/serve.lock").exists());
    }
}

#[cfg(unix)]
async fn request(address: std::net::SocketAddr, auth: Option<&str>) -> std::io::Result<String> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut stream = tokio::net::TcpStream::connect(address).await?;
        let auth = auth.map(|a| format!("Authorization: Basic {a}\r\n")).unwrap_or_default();
        stream.write_all(format!("GET /api/v1/printers HTTP/1.1\r\nHost: {address}\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await?;
        let mut response = String::new();
        stream.take(16384).read_to_string(&mut response).await?;
        Ok(response)
    }).await.map_err(std::io::Error::other)?
}

#[test]
fn check_missing_printer_and_fingerprint_wrong_backend_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let out = cli(root.path(), &cfg)
        .args(["check", "missing"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8(out.stderr).unwrap().trim(),
        "dutchman-print: Printer not found. Check its configured id."
    );
    std::fs::write(&cfg, "[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\n").unwrap();
    let out = cli(root.path(), &cfg)
        .args(["fingerprint", "demo"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8(out.stderr).unwrap().trim(),
        "dutchman-print: Fingerprint requires a configured Bambu printer in the printers backend."
    );
    assert!(!root.path().join("data").exists());
}
