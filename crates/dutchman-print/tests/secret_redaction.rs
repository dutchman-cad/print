//! Adversarial loopback replies must not echo authentication into public diagnostics.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "helpers/controls.rs"]
mod controls;
use axum::{body::Body, http::Request};
use dutchman_print::{backend::Backend, config::Config, printers::Printers};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;

const KEY: &str = "RedactionApiKey_7c19_unique";
const USER: &str = "RedactionUser_6b28_unique";
const PASS: &str = "RedactionPassword_5a37_unique";
fn clean(text: &str) {
    for secret in [KEY, USER, PASS] {
        assert!(
            !text.contains(secret),
            "Credential appeared in a public diagnostic"
        );
    }
}
struct Fake {
    url: String,
    hits: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fake {
    async fn new(mode: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        let mode = mode.to_owned();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mode = mode.clone();
                let count = count.clone();
                tokio::spawn(async move {
                    // Read the complete request before replying and closing. A reset with
                    // unread body bytes can hide the diagnostic under test on Windows.
                    let mut bytes = Vec::new();
                    tokio::time::timeout(std::time::Duration::from_secs(30), async {
                        while !bytes.ends_with(b"\r\n\r\n") {
                            bytes.push(socket.read_u8().await.unwrap());
                            assert!(bytes.len() <= 16384);
                        }
                        let length = String::from_utf8_lossy(&bytes)
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        assert!(length <= 1 << 20);
                        let mut body = vec![0; length];
                        socket.read_exact(&mut body).await.unwrap();
                    })
                    .await
                    .unwrap();
                    count.fetch_add(1, Ordering::SeqCst);
                    if String::from_utf8_lossy(&bytes).starts_with("POST /api/v1/connect ") {
                        let body =
                            format!(r#"{{"token":"{KEY}","series":"Synthetic","headType":3}}"#);
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = socket.write_all(response.as_bytes()).await;
                        return;
                    }
                    if mode == "drop" {
                        return;
                    }
                    // Echo every configured credential in both malformed and error bodies.
                    let body = format!("invalid JSON {KEY} {USER} {PASS}");
                    let code = if mode == "malformed" { "200" } else { &mode };
                    let response = format!("HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\nWWW-Authenticate: Digest realm=\"test\", nonce=\"synthetic\", qop=\"auth\"\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { url, hits, task }
    }
}
fn config(kind: &str, url: &str) -> (Config, String) {
    if kind == "snapmaker-2" {
        let port = url.rsplit(':').next().unwrap();
        let text = format!("[backend]\nkind='printers'\n[[printers]]\nid='test'\nname='Synthetic'\nmodel='Synthetic'\nkind='snapmaker-2'\nhost='127.0.0.1'\nport={port}\n");
        return (toml::from_str(&text).unwrap(), text);
    }
    let (backend, auth) = match kind {
        "digest" => ("prusalink", format!("username='{USER}'\npassword='{PASS}'")),
        "duet" => (kind, format!("password='{PASS}'")),
        _ => (kind, format!("api_key='{KEY}'")),
    };
    let slicer = if backend == "prusalink" {
        "prusaslicer"
    } else {
        "orcaslicer"
    };
    let text = format!("[backend]\nkind='printers'\n[slicer]\nkind='{slicer}'\npath='{}'\ndatadir='{}'\n[[printers]]\nid='test'\nname='Synthetic'\nmodel='Synthetic'\nkind='{backend}'\nurl='{url}'\n{auth}\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n{}", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), std::env::temp_dir().display(), if kind == "repetier" { "slug='synthetic'" } else { "" });
    (toml::from_str(&text).unwrap(), text)
}
async fn error(kind: &str, config: Config) -> dutchman_print::backend::Error {
    let p = config.printers.into_iter().next().unwrap();
    match kind {
        "prusalink" | "digest" => dutchman_print::prusalink::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
        "octoprint" => dutchman_print::octoprint::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
        "moonraker" => dutchman_print::moonraker::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
        "duet" => dutchman_print::duet::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
        _ => dutchman_print::repetier::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
    }
}
#[tokio::test]
async fn http_failure_matrix_keeps_credentials_private() {
    for kind in [
        "prusalink",
        "digest",
        "octoprint",
        "moonraker",
        "duet",
        "repetier",
        "snapmaker-2",
    ] {
        for mode in ["401", "403", "500", "malformed", "drop"] {
            let fake = Fake::new(mode).await;
            let (settings, text) = config(kind, &fake.url);
            if kind == "snapmaker-2" {
                let p = settings.printers.into_iter().next().unwrap();
                let client = dutchman_print::snapmaker::http::Client::new(p).unwrap();
                clean(&serde_json::to_string(&client.snapshot().await).unwrap());
                client.shutdown().await;
            } else {
                let e = error(kind, settings).await;
                clean(&format!("{e}"));
                clean(&format!("{e:?}"));
            }
            let (settings, _) = config(kind, &fake.url);
            let backend = Arc::new(Printers::one_shot(settings).unwrap());
            let reports = backend.printers().await.unwrap();
            clean(&serde_json::to_string(&reports).unwrap());
            let (_dir, app) = controls::app_backend(backend.clone());
            for request in [
                Request::get("/api/v1/printers")
                    .body(Body::empty())
                    .unwrap(),
                Request::post("/api/v1/confirmations")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"printer":"test","action":"pause"}"#))
                    .unwrap(),
            ] {
                let response = app.clone().oneshot(request).await.unwrap();
                let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                    .await
                    .unwrap();
                clean(&String::from_utf8_lossy(&body));
            }
            backend.shutdown().await.unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            std::fs::write(&path, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&path)
                .arg("--data-dir")
                .arg(dir.path().join("data"))
                .args(["printers", "--json"])
                .env_remove("DUTCHMAN_PRINT_PASSWORD")
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{kind}/{mode}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
            clean(&String::from_utf8_lossy(&output.stdout));
            clean(&String::from_utf8_lossy(&output.stderr));
            assert!(fake.hits.load(Ordering::SeqCst) >= 3, "{kind}/{mode}");
        }
    }
}

#[test]
fn https_proxy_url_credentials_are_rejected_without_echoing() {
    // URL userinfo is deliberately unsupported: no HTTP request may be made.
    for kind in ["octoprint", "moonraker", "duet", "repetier"] {
        let url = format!("https://{USER}:{PASS}@127.0.0.1:443/proxy");
        let (_, text) = config(kind, &url);
        let error = Config::from_text(&text, None).err().unwrap();
        clean(&error.to_string());
        clean(&format!("{error:?}"));
    }
}
