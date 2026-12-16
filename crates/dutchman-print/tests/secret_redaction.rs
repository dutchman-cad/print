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

// Runtime values keep the test independent of literal diagnostic filtering.
fn secret(field: &str) -> String {
    format!("Synthetic_{}_{}_private", field, std::process::id())
}
fn clean(text: &str) {
    for field in [
        "api_key",
        "username",
        "password",
        "access_code",
        "session_key",
        "token",
        "cert_sha256",
        "proxy",
        "host",
        "local_path",
    ] {
        assert!(
            !text.contains(&secret(field)),
            "Credential appeared in a public diagnostic ({field})"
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
                let key = secret("token");
                let session = secret("session_key");
                let echoed = [
                    "api_key",
                    "username",
                    "password",
                    "access_code",
                    "session_key",
                    "token",
                ]
                .map(secret)
                .join(" ");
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
                            format!(r#"{{"token":"{key}","series":"Synthetic","headType":3}}"#);
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = socket.write_all(response.as_bytes()).await;
                        return;
                    }
                    if mode == "drop" {
                        return;
                    }
                    // Echo every configured credential in both malformed and error bodies.
                    let request = String::from_utf8_lossy(&bytes);
                    if request.starts_with("GET /rr_connect?")
                        || request.starts_with("GET /machine/connect?")
                    {
                        let body = format!(r#"{{"err":0,"sessionKey":"{session}"}}"#);
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = socket.write_all(response.as_bytes()).await;
                        return;
                    }
                    let body = if mode == "echo" {
                        serde_json::json!({"job":{"file":{"display":echoed}},"result":{"status":{"print_stats":{"filename":echoed}}}}).to_string()
                    } else {
                        format!("invalid JSON {echoed}")
                    };
                    let code = if matches!(mode.as_str(), "malformed" | "echo") {
                        "200"
                    } else {
                        &mode
                    };
                    let response = format!("HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\nWWW-Authenticate: Digest realm=\"test\", nonce=\"synthetic\", qop=\"auth\"\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { url, hits, task }
    }
}
fn config(kind: &str, url: &str) -> (Config, String) {
    let key = secret("api_key");
    let user = secret("username");
    let pass = secret("password");
    if matches!(kind, "snapmaker-2" | "snapmaker-j1") {
        let port = url.rsplit(':').next().unwrap();
        let text = format!("[backend]\nkind='printers'\n[[printers]]\nid='test'\nname='Synthetic'\nmodel='Synthetic'\nkind='{kind}'\nhost='127.0.0.1'\nport={port}\n");
        return (toml::from_str(&text).unwrap(), text);
    }
    if matches!(kind, "bambu" | "elegoo-sdcp") {
        let port = url.rsplit(':').next().unwrap();
        let extra = if kind == "bambu" {
            format!("serial='SYNTHETIC'\naccess_code='{}'\ncert_sha256='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'", secret("access_code"), "0".repeat(64))
        } else {
            "profile='centauri'".into()
        };
        let text = format!("[backend]\nkind='printers'\n[slicer]\nkind='orcaslicer'\npath='{}'\ndatadir='{}'\n[[printers]]\nid='test'\nname='Synthetic'\nmodel='Synthetic'\nkind='{kind}'\nhost='127.0.0.1'\nport={port}\n{extra}\n", env!("CARGO_BIN_EXE_dutchman-fake-slicer"), std::env::temp_dir().display());
        return (toml::from_str(&text).unwrap(), text);
    }
    let (backend, auth) = match kind {
        "digest" => ("prusalink", format!("username='{user}'\npassword='{pass}'")),
        "duet" | "duet-sbc" => (kind, format!("password='{pass}'")),
        _ => (kind, format!("api_key='{key}'")),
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
        "moonraker" | "snapmaker-u1" => dutchman_print::moonraker::Client::new(p)
            .unwrap()
            .snapshot()
            .await
            .err()
            .unwrap(),
        "duet" | "duet-sbc" => dutchman_print::duet::Client::new(p)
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
    let mut cases = tokio::task::JoinSet::new();
    let mut completed = 0;
    for kind in [
        "prusalink",
        "digest",
        "octoprint",
        "moonraker",
        "duet",
        "repetier",
        "snapmaker-2",
        "snapmaker-j1",
        "snapmaker-u1",
        "duet-sbc",
        "bambu",
        "elegoo-sdcp",
    ] {
        for mode in ["401", "403", "500", "malformed", "drop", "echo"] {
            // Each case owns its server, backend, history and CLI data directory.
            // Bound concurrency so slow runners do not launch all 144 CLIs at once.
            if cases.len() == 12 {
                cases.join_next().await.unwrap().unwrap();
                completed += 1;
            }
            cases.spawn(redaction_case(kind, mode));
        }
    }
    while let Some(case) = cases.join_next().await {
        case.unwrap();
        completed += 1;
    }
    assert_eq!(completed, 72, "Every backend/reply combination must finish");
}

async fn redaction_case(kind: &'static str, mode: &'static str) {
    let fake = Fake::new(mode).await;
    let (settings, text) = config(kind, &fake.url);
    if kind == "snapmaker-2" {
        let p = settings.printers.into_iter().next().unwrap();
        let client = dutchman_print::snapmaker::http::Client::new(p).unwrap();
        clean(&serde_json::to_string(&client.snapshot().await).unwrap());
        client.shutdown().await;
    } else if !matches!(kind, "snapmaker-j1" | "bambu" | "elegoo-sdcp") {
        let e = error(kind, settings).await;
        clean(&format!("{e}"));
        clean(&format!("{e:?}"));
    }
    let (settings, _) = config(kind, &fake.url);
    let backend = Arc::new(Printers::one_shot(settings).unwrap());
    let reports = backend.printers().await.unwrap();
    let refused = backend.pause("test").await.err().unwrap();
    clean(&refused.to_string());
    clean(&format!("{refused:?}"));
    clean(&serde_json::to_string(&reports).unwrap());
    let (history_dir, app) = controls::app_backend(backend.clone());
    let safety = dutchman_print::safety::Safety::new(backend.clone())
        .with_history(history_dir.path().to_path_buf());
    safety.poll_history_best_effort(false).await;
    safety.flush_history().await;
    if let Ok(history) = std::fs::read_to_string(history_dir.path().join("history.jsonl")) {
        clean(&history);
    }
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
    let refused = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&path)
        .arg("--data-dir")
        .arg(dir.path().join("data"))
        .args(["pause", "test", "--yes"])
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .output()
        .await
        .unwrap();
    assert!(
        !refused.status.success(),
        "{kind}/{mode}: pause must be refused"
    );
    clean(&String::from_utf8_lossy(&refused.stdout));
    clean(&String::from_utf8_lossy(&refused.stderr));
    let history = dir.path().join("data/history.jsonl");
    if history.exists() {
        clean(&std::fs::read_to_string(history).unwrap());
    }
    if !matches!(kind, "snapmaker-j1" | "bambu" | "elegoo-sdcp") {
        assert!(fake.hits.load(Ordering::SeqCst) >= 3, "{kind}/{mode}");
    }
}

#[test]
fn https_proxy_url_credentials_are_rejected_without_echoing() {
    let user = secret("username");
    let pass = secret("password");
    // URL userinfo is deliberately unsupported: no HTTP request may be made.
    for kind in ["octoprint", "moonraker", "duet", "repetier"] {
        let url = format!("https://{user}:{pass}@127.0.0.1:443/proxy");
        let (_, text) = config(kind, &url);
        let error = Config::from_text(&text, None).err().unwrap();
        clean(&error.to_string());
        clean(&format!("{error:?}"));
    }
}

#[tokio::test]
async fn decoded_http_telemetry_cannot_return_echoed_credentials() {
    for kind in ["prusalink", "octoprint", "moonraker", "snapmaker-u1"] {
        let fake = Fake::new("echo").await;
        let (settings, _) = config(kind, &fake.url);
        let printer = settings.printers.into_iter().next().unwrap();
        let reply = match kind {
            "prusalink" => {
                dutchman_print::prusalink::Client::new(printer)
                    .unwrap()
                    .json("/api/v1/status")
                    .await
            }
            "octoprint" => {
                dutchman_print::octoprint::Client::new(printer)
                    .unwrap()
                    .json("/api/job")
                    .await
            }
            _ => {
                dutchman_print::moonraker::Client::new(printer)
                    .unwrap()
                    .json("/printer/objects/query")
                    .await
            }
        };
        let error = reply.unwrap_err();
        clean(&error.to_string());
        clean(&format!("{error:?}"));
    }
}

#[test]
fn configuration_diagnostics_do_not_echo_private_values_or_unknown_keys() {
    for field in [
        "api_key",
        "password",
        "access_code",
        "cert_sha256",
        "proxy",
        "url",
        "host",
        "ca_file",
    ] {
        let private = secret(field);
        // Reuse a private value as an otherwise valid ID, with an error later in the entry.
        let text = format!("[backend]\nkind='printers'\n[[printers]]\nid='{private}'\nname='Synthetic'\nmodel=''\n{field}='{private}'\nkind='unsupported'\n");
        let error = Config::from_text(&text, None).err().unwrap();
        assert!(!error.contains(&private), "{field}: {error}");
        assert!(error.contains("[redacted]") || error.contains("Printer entry 1"));
    }
    for private in [
        secret("api_key"),
        "synthetic_private_password".into(),
        "https://user:pass@private.invalid/key".into(),
        "/private/user/config".into(),
    ] {
        for setting in [format!("[backend]\nkind='simulated'\n[slicer]\nkind='{private}'"), format!("[backend]\nkind='{private}'"), format!("[backend]\nkind='simulated'\n[[printers]]\nid='p'\nname='Synthetic'\nmodel=''\nfault='{private}'"), format!("[backend]\nkind='simulated'\n[[printers]]\nid='p'\nname='Synthetic'\nmodel=''\n'{private}'=true")] {
            let error = Config::from_text(&setting, None).err().unwrap();
            assert!(!error.contains(&private), "{error}");
        }
    }
}

#[test]
fn config_file_errors_omit_the_local_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(secret("password"));
    let error = Config::load(&path).err().unwrap();
    clean(&error);
    assert!(!error.contains(&dir.path().display().to_string()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&path, "[backend]\nkind='simulated'").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = Config::load(&path).err().unwrap();
        clean(&error);
        assert!(!error.contains(&dir.path().display().to_string()));
        assert!(error.contains("chmod 600"));
    }
}

#[tokio::test]
async fn missing_orca_profile_omits_profile_and_search_paths() {
    use dutchman_print::{
        backend::Options,
        slicer::{OutputKind, Slicer},
    };
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.3mf");
    std::fs::write(&input, b"synthetic").unwrap();
    let root = dir.path().join(secret("password"));
    let settings = dutchman_print::slicer::Config {
        kind: "orcaslicer".into(),
        path: Some(env!("CARGO_BIN_EXE_dutchman-fake-slicer").into()),
        datadir: Some(root.clone()),
        definition: None,
        settings: Vec::new(),
        timeout_seconds: 30,
    };
    let slicer = Slicer::new(settings).unwrap();
    let (config, _) = config("moonraker", "http://127.0.0.1:1");
    let mut printer = config.printers.into_iter().next().unwrap();
    printer.printer_profile = Some(secret("api_key"));
    let error = slicer
        .prepare(&input, &printer, &Options::default(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    clean(&error);
    assert!(!error.contains(&dir.path().display().to_string()));
    assert!(
        error.contains("Check its name, inheritance, and slicer.datadir"),
        "{error}"
    );
}

#[tokio::test]
async fn proxy_refusal_details_omit_credentials_and_private_addresses() {
    for mode in ["401", "403", "407", "500", "malformed", "drop"] {
        let fake = Fake::new(mode).await;
        let (mut settings, _) = config("moonraker", "https://127.0.0.1:443/private-api");
        let proxy = fake.url.replacen(
            "http://",
            &format!("http://{}:{}@", secret("username"), secret("password")),
            1,
        );
        let printer = settings.printers.first_mut().unwrap();
        printer.proxy = Some(proxy.clone());
        let backend = Printers::one_shot(settings).unwrap();
        let reports = backend.printers().await.unwrap();
        let text = serde_json::to_string(&reports).unwrap();
        clean(&text);
        assert!(!text.contains(&fake.url), "{text}");
        assert!(!text.contains("private-api"), "{text}");
        assert!(!text.contains(&proxy), "{text}");
        backend.shutdown().await.unwrap();
    }
}
