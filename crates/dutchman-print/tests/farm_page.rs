//! The read-only farm page: its files, access rules, and the JSON it reads. Simulated printers
//! only; no printer connections.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::io::{BufRead as _, Cursor, Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use dutchman_print::config::Config;
use dutchman_print::simulated::{Simulated, SystemClock};
use dutchman_print::{router, ServerConfig};
use serde_json::{json, Value};
use tower::ServiceExt as _;

const HTML: &str = include_str!("../src/farm_page/farm.html");
const WORDS: &str = include_str!("../src/farm_page/words.js");
const SCRIPT: &str = include_str!("../src/farm_page/farm.js");
const STYLE: &str = include_str!("../src/farm_page/farm.css");
const FILES: [(&str, &str, &str); 5] = [
    ("/", "text/html; charset=utf-8", HTML),
    ("/farm", "text/html; charset=utf-8", HTML),
    ("/words.js", "text/javascript; charset=utf-8", WORDS),
    ("/farm.js", "text/javascript; charset=utf-8", SCRIPT),
    ("/farm.css", "text/css; charset=utf-8", STYLE),
];
const ONE: &str = "[[printers]]\nid = 'demo'\nname = 'Demo'\nmodel = 'Synthetic'\n";

fn app(dir: &Path, printers: &str, change: impl FnOnce(&mut ServerConfig)) -> Router {
    let config: Config =
        toml::from_str(&format!("[backend]\nkind = 'simulated'\n{printers}")).unwrap();
    let mut settings = ServerConfig::default();
    settings.storage.data_dir = dir.to_path_buf();
    settings.storage.min_free = 0;
    change(&mut settings);
    let backend = Simulated::new(config, Arc::new(SystemClock::default())).unwrap();
    router(Arc::new(backend), settings)
}
fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    (parts.status, parts.headers, bytes.to_vec())
}
async fn read(app: &Router, path: &str) -> Value {
    let (status, _, body) = send(app, request("GET", path)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn files_are_served_with_strict_headers() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |_| {});
    for (path, kind, text) in FILES {
        let (status, headers, body) = send(&app, request("GET", path)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], kind);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        let policies = headers.get_all(header::CONTENT_SECURITY_POLICY);
        assert_eq!(policies.iter().count(), 1);
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(policy.starts_with("default-src 'none'; script-src 'self'; style-src 'self';"));
        assert!(!policy.contains("unsafe") && !policy.contains("data:") && !policy.contains('*'));
        assert_eq!(body, text.as_bytes());
        let (status, _, body) = send(&app, request("HEAD", path)).await;
        assert_eq!((status, body.len()), (StatusCode::OK, 0));
    }
    // The API's replies keep the shared policy.
    let (_, headers, _) = send(&app, request("GET", "/api/v1/printers")).await;
    assert!(!headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .contains("'self'; connect-src"));
}

#[tokio::test]
async fn the_page_takes_no_changes() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |_| {});
    for (path, ..) in FILES {
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            let (status, headers, _) = send(&app, request(method, path)).await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            assert!(headers.contains_key(header::ALLOW));
        }
    }
}

#[tokio::test]
async fn the_off_switch_looks_like_an_unknown_path() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |settings| settings.farm_page = false);
    let unknown = send(&app, request("GET", "/nothing-here")).await;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    for (path, ..) in FILES {
        let (status, headers, body) = send(&app, request("GET", path)).await;
        assert_eq!((status, &body), (unknown.0, &unknown.2), "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    }
    read(&app, "/api/v1/printers").await;
}

#[test]
fn the_config_switch_is_checked() {
    let config =
        |server: &str| Config::from_text(&format!("[backend]\nkind = 'simulated'\n{server}"), None);
    assert!(config("").unwrap().server.farm_page);
    assert!(config("[server]\n").unwrap().server.farm_page);
    let off = config("[server]\nfarm_page = false\n").unwrap();
    assert!(!off.server.farm_page);
    for wrong in ["farm_page = 'no'", "farm_page = 1", "farm = false"] {
        assert_eq!(
            config(&format!("[server]\n{wrong}\n")).err().unwrap(),
            "The [server] table takes only farm_page, which is true or false. See docs/print.md.",
            "{wrong}"
        );
    }
}

#[tokio::test]
async fn a_password_protects_every_file() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |settings| {
        settings.login = Some(("dutchman".into(), "private-test-value".into()));
    });
    let login = |text: &str| {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(text)
        )
    };
    for (path, _, text) in FILES {
        for wrong in [None, Some(login("dutchman:wrong"))] {
            let mut attempt = request("GET", path);
            if let Some(value) = wrong {
                attempt
                    .headers_mut()
                    .insert(header::AUTHORIZATION, value.parse().unwrap());
            }
            let (status, headers, body) = send(&app, attempt).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            assert!(headers[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap()
                .starts_with("Basic "));
            assert!(!String::from_utf8_lossy(&body).contains("Print farm"));
        }
        let mut allowed = request("GET", path);
        allowed.headers_mut().insert(
            header::AUTHORIZATION,
            login("dutchman:private-test-value").parse().unwrap(),
        );
        // A browser sends the password to this address only, so any name may lead here.
        allowed
            .headers_mut()
            .insert(header::HOST, "prints.example".parse().unwrap());
        let (status, _, body) = send(&app, allowed).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, text.as_bytes());
        assert!(!text.contains("private-test-value"));
    }
}

#[tokio::test]
async fn a_wrong_host_is_refused_without_a_password() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |settings| {
        settings.public_origin = vec!["https://cad.example.org".into()];
    });
    for (host, expected) in [
        ("127.0.0.1:8730", StatusCode::OK),
        ("[::1]:8730", StatusCode::OK),
        ("localhost:8730", StatusCode::OK),
        ("cad.example.org", StatusCode::OK),
        ("evil.example:8730", StatusCode::FORBIDDEN),
        ("127.0.0.1.evil.example", StatusCode::FORBIDDEN),
    ] {
        for (path, ..) in FILES {
            let mut asked = request("GET", path);
            asked
                .headers_mut()
                .insert(header::HOST, host.parse().unwrap());
            let (status, _, body) = send(&app, asked).await;
            assert_eq!(status, expected, "{host} {path}");
            if expected == StatusCode::FORBIDDEN {
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"error": "Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address."})
                );
            }
        }
    }
}

#[tokio::test]
async fn the_page_opens_while_saved_files_are_damaged() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("saved.json"), b"damaged").unwrap();
    let app = app(dir.path(), ONE, |_| {});
    assert_eq!(send(&app, request("GET", "/")).await.0, StatusCode::OK);
    let printers = read(&app, "/api/v1/printers").await;
    assert!(printers[0]["detail"]
        .as_str()
        .unwrap()
        .contains("Stop works"));
}

/// The script may read and nothing else, and it may never build markup from a name.
#[test]
fn the_files_only_read_and_load_nothing_from_elsewhere() {
    assert_eq!(SCRIPT.matches("fetch(").count(), 1);
    assert_eq!(SCRIPT.matches("method:").count(), 1);
    assert!(SCRIPT.contains("method: \"GET\","));
    for forbidden in [
        "POST",
        "PUT",
        "DELETE",
        "PATCH",
        "XMLHttpRequest",
        "sendBeacon",
        "WebSocket",
        "EventSource",
        "importScripts",
        "import(",
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "createContextualFragment",
        "DOMParser",
        "document.write",
        "eval(",
        "Function(",
        "localStorage",
        "sessionStorage",
        "document.cookie",
        ".style",
        "/confirmations",
        "/proposals",
        "/dispatch",
    ] {
        assert!(!SCRIPT.contains(forbidden), "farm.js uses {forbidden}");
        assert!(!WORDS.contains(forbidden), "words.js uses {forbidden}");
    }
    for forbidden in [
        "<form",
        "<button",
        "<input",
        "<iframe",
        "<base",
        "<style",
        "style=",
        "javascript:",
    ] {
        assert!(!HTML.contains(forbidden), "farm.html uses {forbidden}");
    }
    // An inline handler such as onclick=.
    for rest in HTML.split(" on").skip(1) {
        assert!(!rest.split([' ', '>']).next().unwrap().contains('='));
    }
    assert!(!WORDS.contains("fetch"));
    assert_eq!(HTML.matches("<script").count(), 2);
    assert!(HTML.contains("<script src=\"words.js\" defer></script>"));
    assert!(HTML.contains("<script src=\"farm.js\" defer></script>"));
    for (name, text) in [("html", HTML), ("js", SCRIPT), ("css", STYLE)] {
        for outside in ["http:", "https:", "url(", "@import", "\"//", "'//"] {
            assert!(!text.contains(outside), "farm.{name} loads {outside}");
        }
    }
    // Where Stop is must be on the page even when the script cannot run.
    let words = HTML.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(words.contains("To stop a print, use Stop on the printer, in SolidCraft, or run"));
    assert!(words.contains("<code>dutchman-print stop</code>"));
}

/// Every element the script looks up exists in the page.
#[test]
fn the_script_and_the_page_name_the_same_parts() {
    for part in SCRIPT.split("find(\"").skip(1) {
        let id = part.split('"').next().unwrap();
        assert!(HTML.contains(&format!("id=\"{id}\"")), "Missing {id}");
    }
}

fn model() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap().into_inner()
}
async fn change(app: &Router, path: &str, kind: &str, body: Vec<u8>, token: &str) -> Value {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, kind)
        .header("Plugin-Confirmation", token.repeat(64))
        .body(Body::from(body))
        .unwrap();
    let (status, _, body) = send(app, request).await;
    assert!(
        status.is_success(),
        "{path}: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap_or(Value::Null)
}
async fn confirmed(app: &Router, path: &str, intent: Value, token: &str) {
    let json = "application/json";
    let body = intent.to_string().into_bytes();
    let challenge = change(app, "/api/v1/confirmations", json, body, "f").await;
    let body = json!({"confirmation": challenge["id"]})
        .to_string()
        .into_bytes();
    change(app, path, json, body, token).await;
}
async fn prepare(app: &Router, name: &str) -> String {
    let path = format!("/api/v1/jobs?printer=demo&name={name}");
    let job = change(app, &path, "model/3mf", model(), "e").await;
    job["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_running_print_gives_the_page_what_it_shows() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), ONE, |_| {});
    let id = prepare(&app, "Bracket").await;
    let waiting = prepare(&app, "Lid").await;
    let clear = json!({"action": "clear", "printer": "demo"});
    confirmed(&app, "/api/v1/printers/demo/clear", clear, "a").await;
    let idle = read(&app, "/api/v1/printers").await;
    assert!(idle[0].get("tracked_job_id").is_none());
    let start = json!({"action": "start", "printer": "demo", "job": id});
    confirmed(&app, &format!("/api/v1/jobs/{id}/start"), start, "b").await;
    let entry = json!({"job": waiting, "target": "demo"}).to_string();
    let json = "application/json";
    change(&app, "/api/v1/queue", json, entry.into_bytes(), "c").await;

    let printers = read(&app, "/api/v1/printers").await;
    assert_eq!(printers[0]["state"], "printing");
    assert_eq!(printers[0]["job_name"], "Bracket");
    assert_eq!(printers[0]["tracked_job_id"], id.as_str());
    assert!(printers[0]["progress"].is_number());
    let queue = read(&app, "/api/v1/queue").await;
    assert_eq!(queue[0]["target"], "demo");
    let job = read(&app, &format!("/api/v1/jobs/{waiting}")).await;
    assert_eq!(job["name"], "Lid");
    let history = read(&app, "/api/v1/history?limit=10").await;
    assert_eq!(history[0]["outcome"], "bed_clear");
}

#[tokio::test]
async fn an_outside_job_has_no_tracked_id() {
    let dir = tempfile::tempdir().unwrap();
    let outside = format!("{ONE}external_job = 'Outside'\n");
    let app = app(dir.path(), &outside, |_| {});
    let printers = read(&app, "/api/v1/printers").await;
    assert_eq!(printers[0]["job_name"], "Outside");
    assert!(printers[0].get("tracked_job_id").is_none());
}

#[tokio::test]
async fn odd_names_reach_the_browser_only_as_json() {
    let name = "<script>alert('1')</script> \"x\" \u{202e}gnp.trap";
    let dir = tempfile::tempdir().unwrap();
    let printers = format!("[[printers]]\nid = 'demo'\nname = {name:?}\nmodel = {name:?}\n")
        // Rust escapes the mark as \u{202e}; TOML writes it with four digits.
        .replace("\\u{202e}", "\\u202e");
    let app = app(dir.path(), &printers, |_| {});
    for (path, _, text) in FILES {
        assert_eq!(send(&app, request("GET", path)).await.2, text.as_bytes());
    }
    let (_, headers, body) = send(&app, request("GET", "/api/v1/printers")).await;
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let reports: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reports[0]["name"], name);
}

#[tokio::test]
async fn empty_full_and_offline_farms_answer() {
    let dir = tempfile::tempdir().unwrap();
    let empty = app(dir.path(), "", |_| {});
    assert_eq!(read(&empty, "/api/v1/printers").await, json!([]));
    assert_eq!(read(&empty, "/api/v1/queue").await, json!([]));
    assert_eq!(read(&empty, "/api/v1/history?limit=10").await, json!([]));

    let dir = tempfile::tempdir().unwrap();
    let mut printers = String::new();
    for i in 0..64 {
        let one = ONE.replace("'demo'", &format!("'p{i}'"));
        printers.push_str(&format!("{one}offline = {}\n", i == 7));
    }
    let full = app(dir.path(), &printers, |_| {});
    assert_eq!(send(&full, request("GET", "/")).await.0, StatusCode::OK);
    let reports = read(&full, "/api/v1/printers").await;
    assert_eq!(reports.as_array().unwrap().len(), 64);
    assert_eq!(reports[7]["state"], "offline");
    assert!(reports[7]["detail"].is_string());
}

struct Service(std::process::Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// The status line and body `serve` gives for the page, with this config.
fn served(server: &str) -> String {
    let (said, response) = served_on("127.0.0.1:0", None, server);
    assert_eq!(said, "");
    response
}
/// What the service says before it listens, and its answer to this computer for the page.
fn served_on(listen: &str, password: Option<&str>, server: &str) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!("[backend]\nkind = 'simulated'\n{ONE}{server}"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    let mut service = Service(
        command
            .arg("--config")
            .arg(&config)
            .args(["serve", "--listen", listen, "--data-dir"])
            .arg(dir.path().join("data"))
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
            .envs(password.map(|password| ("DUTCHMAN_PRINT_PASSWORD", password)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut said = String::new();
    let mut lines = std::io::BufReader::new(service.0.stderr.take().unwrap()).lines();
    let address = loop {
        let line = lines.next().unwrap().unwrap();
        match line.strip_prefix("dutchman-print: listening on http://") {
            Some(address) => break address.replace("0.0.0.0", "127.0.0.1"),
            None => said.push_str(&line),
        }
    };
    let mut connection = std::net::TcpStream::connect(&address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        connection,
        "GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    connection.read_to_string(&mut response).unwrap();
    (said, response)
}

#[test]
fn the_page_stays_off_for_a_whole_network_without_a_password() {
    const WHY: &str = "the farm page is off, because this service can be reached from other computers without a password. Set DUTCHMAN_PRINT_PASSWORD to turn the page on.";
    let (said, page) = served_on("0.0.0.0:0", None, "");
    assert!(said.contains(WHY), "{said}");
    assert!(page.starts_with("HTTP/1.1 404 Not Found"), "{page}");
    assert!(!page.contains("Print farm"));
    // With a password the page is there, behind it.
    let (said, page) = served_on("0.0.0.0:0", Some("synthetic"), "");
    assert_eq!(said, "");
    assert!(page.starts_with("HTTP/1.1 401 Unauthorized"), "{page}");
    // A page that is turned off needs no reason.
    let (said, _) = served_on("0.0.0.0:0", None, "[server]\nfarm_page = false\n");
    assert!(!said.contains("farm page"), "{said}");
}

#[test]
fn serve_follows_the_config_switch() {
    let shown = served("");
    assert!(shown.starts_with("HTTP/1.1 200 OK"), "{shown}");
    assert!(shown.contains("<title>Print farm</title>"));
    let off = served("[server]\nfarm_page = false\n");
    assert!(off.starts_with("HTTP/1.1 404 Not Found"), "{off}");
    assert!(!off.contains("Print farm"));
}

/// Runs the script's own tests where Node.js is installed, as on the CI machines.
#[test]
fn script_tests_pass_in_node() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let files = ["farm_page.test.js", "farm_words.test.js"].map(|file| tests.join(file));
    match Command::new("node").arg("--test").args(files).output() {
        Ok(output) => assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Node.js is not installed, so the farm page's script tests did not run.");
        }
        Err(error) => panic!("Cannot run node: {error}"),
    }
}
