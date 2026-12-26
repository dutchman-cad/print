//! Connection failures are observations, not evidence that a command was not sent.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "helpers/synthetic_server.rs"]
mod synthetic_server;

use axum::{body::Body, http::Request};
use dutchman_print::{backend::Backend, config::Config, printers::Printers};
use serde_json::{json, Value};
use std::{io::Write as _, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;

const PRUSALINK_CERTIFICATE: &str =
    "Cannot verify the PrusaLink HTTPS connection. Check the certificate trust and hostname.";

fn configuration(kind: &str, host: &str, port: u16, tls: bool) -> String {
    let mut text = format!(
        "[backend]\nkind='printers'\n[[printers]]\nid='test'\nname='Test'\nmodel='Synthetic'\nkind='{kind}'\n"
    );
    if kind == "elegoo-sdcp" {
        text.push_str(&format!("host='{host}'\nport={port}\nprofile='resin'\n"));
    } else {
        if kind == "bambu" {
            text.push_str(&format!("host='{host}'\nport={port}\nserial='TESTSERIAL'\naccess_code='test-access'\ncert_sha256='{}'\n", "00".repeat(32)));
        } else {
            let scheme = if tls { "https" } else { "http" };
            text.push_str(&format!("url='{scheme}://{host}:{port}'\n"));
            if matches!(kind, "prusalink" | "octoprint" | "repetier") {
                text.push_str("api_key='test-secret'\n");
            }
            if kind == "repetier" {
                text.push_str("slug='test'\n");
            }
        }
        if matches!(kind, "prusalink" | "duet" | "repetier") {
            text.push_str("nozzle_diameter=0.4\n");
        }
        text.push_str("printer_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n");
        let slicer = if kind == "bambu" {
            "orcaslicer"
        } else {
            "prusaslicer"
        };
        // TOML basic strings use the same escaping as a JSON string, including Windows paths.
        text.push_str(&format!(
            "[slicer]\nkind='{slicer}'\npath={}\n",
            serde_json::to_string(env!("CARGO_BIN_EXE_dutchman-fake-slicer")).unwrap()
        ));
    }
    text
}

fn no_sent(value: &Value) {
    match value {
        Value::Object(fields) => {
            assert!(!fields.contains_key("sent"), "{value}");
            for child in fields.values() {
                no_sent(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                no_sent(child);
            }
        }
        _ => {}
    }
}

async fn reply(app: &axum::Router, request: Request<Body>) -> (u16, Value) {
    let response = tokio::time::timeout(Duration::from_secs(90), app.clone().oneshot(request))
        .await
        .unwrap()
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn exercise(kind: &str, host: &str, port: u16, tls: bool) {
    let dir = tempfile::tempdir().unwrap();
    let text = configuration(kind, host, port, tls);
    let config: Config = toml::from_str(&text).unwrap();
    let backend = Arc::new(Printers::new(config).unwrap());
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
    let app = dutchman_print::router(backend.clone(), settings);
    for path in [
        "/api/v1/printers",
        "/api/v1/printers/test/check",
        "/api/v1/history",
    ] {
        let (status, value) = reply(&app, Request::get(path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, 200, "{kind}: {path}: {value}");
        no_sent(&value);
        if path.ends_with("history") {
            assert_eq!(value, json!([]));
        } else if path.ends_with("check") {
            assert_eq!(value["reads"].as_array().unwrap().len(), 2);
            // A slow name server can time out for one read and answer for the other. Both reads
            // are offline then, but for different reasons.
            let same =
                value["reads"][0]["status"]["detail"] == value["reads"][1]["status"]["detail"];
            assert!(same || host.ends_with(".invalid"), "{kind}: {value}");
            assert_eq!(value["stable_state"], same, "{kind}: {value}");
            for read in value["reads"].as_array().unwrap() {
                assert_eq!(read["status"]["state"], "offline");
                assert!(read["status"]["detail"].as_str().is_some());
            }
        } else {
            assert_eq!(value.as_array().unwrap().len(), 1);
            assert_eq!(value[0]["state"], "offline");
            assert!(value[0]["detail"].as_str().is_some());
        }
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("3D/test.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    let model = zip.finish().unwrap().into_inner();
    let mut body = b"--offline\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ntest\r\n--offline\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.3mf\"\r\n\r\n".to_vec();
    body.extend_from_slice(&model);
    body.extend_from_slice(b"\r\n--offline--\r\n");
    let (status, value) = reply(
        &app,
        Request::post("/api/v1/jobs")
            .header("Content-Type", "multipart/form-data; boundary=offline")
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    if kind == "elegoo-sdcp" {
        // This is an existing unsupported-upload refusal, independent of connectivity.
        assert_eq!(status, 409);
        assert_eq!(
            value,
            json!({"error": dutchman_print::elegoo_sdcp::RESIN_FILES, "sent": false})
        );
    } else if tls && kind == "prusalink" {
        // PrusaLink names a failed certificate check, so the user can fix trust or the hostname.
        assert_eq!(status, 409, "{kind}: {value}");
        assert_eq!(value, json!({"error": PRUSALINK_CERTIFICATE}));
        no_sent(&value);
    } else {
        assert_eq!(status, 503, "{kind}: {value}");
        assert_eq!(
            value,
            json!({"error": "The backend is unavailable or offline. Try again later."})
        );
        no_sent(&value);
    }
    backend.shutdown().await.unwrap();

    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(dir.path().join("test.3mf"), model).unwrap();
    let root = dir.path().to_path_buf();
    let kind = kind.to_owned();
    tokio::task::spawn_blocking(move || {
        for args in [
            vec!["printers", "--json"],
            vec!["check", "test", "--json"],
            vec!["history", "--json"],
        ] {
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&path)
                .arg("--data-dir")
                .arg(root.join("cli"))
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(0),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            no_sent(&serde_json::from_slice::<Value>(&out.stdout).unwrap());
        }
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(root.join("cli"))
            .arg("print")
            .arg(root.join("test.3mf"))
            .args(["--printer", "test", "--json"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if kind == "elegoo-sdcp" {
            assert_eq!(
                value,
                json!({"error": dutchman_print::elegoo_sdcp::RESIN_FILES, "sent": false})
            );
        } else if tls && kind == "prusalink" {
            assert_eq!(value, json!({"error": PRUSALINK_CERTIFICATE}));
        } else {
            assert_eq!(
                value,
                json!({"error": "The backend is unavailable or offline. Try again later."})
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_connections_keep_offline_api_and_cli_results() {
    let listener = synthetic_server::listen_std();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "duet",
        "repetier",
        "bambu",
        "elegoo-sdcp",
    ] {
        exercise(kind, "127.0.0.1", port, false).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bambu_keeps_the_offline_reason_while_a_retry_is_unanswered() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        // Refuse the first connection, then accept retries without ever answering.
        drop(listener.accept().await.unwrap());
        let mut held = Vec::new();
        loop {
            held.push(listener.accept().await.unwrap());
        }
    });
    let config: Config = toml::from_str(&configuration("bambu", "127.0.0.1", port, false)).unwrap();
    let backend = Printers::new(config).unwrap();
    let report = dutchman_print::check::read(&backend, "test", None)
        .await
        .unwrap();
    for read in &report.reads {
        assert_eq!(
            read.status.detail.as_deref(),
            Some("Bambu connection unavailable. Check printer trust and LAN settings."),
            "read {}",
            read.step
        );
    }
    assert!(report.stable_state);
    backend.shutdown().await.unwrap();
    server.abort();
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_failures_keep_offline_api_and_cli_results() {
    let listener = synthetic_server::listen().await;
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut bytes = [0; 8192];
                // Consume the ClientHello before returning a non-TLS response.
                let _ =
                    tokio::time::timeout(Duration::from_secs(30), stream.read(&mut bytes)).await;
                let _ = stream
                    .write_all(b"HTTP/1.0 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    // SDCP uses plain WebSocket, so there is no TLS connection to fail.
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "duet",
        "repetier",
        "bambu",
    ] {
        exercise(kind, "127.0.0.1", port, true).await;
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dns_failures_keep_offline_api_and_cli_results() {
    // RFC 2606 reserves .invalid: no printer can exist at this name.
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "duet",
        "repetier",
        "bambu",
        "elegoo-sdcp",
    ] {
        exercise(kind, "offline-printer.invalid", 12345, false).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_history_poll_preserves_tracked_jobs_without_an_outcome() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    // PrusaLink reconciliation performs a live read for this tracked job.
    let kind = "prusalink";
    let dir = tempfile::tempdir().unwrap();
    let config: Config = toml::from_str(&configuration(kind, "127.0.0.1", port, false)).unwrap();
    let backend = Arc::new(Printers::new(config).unwrap());
    let jobs = json!({"one": {
        "job": {"id":"one", "printer":"test", "name":"Synthetic",
            "state":"printing", "estimate":{}, "progress":null, "seconds_left":null},
        "path":"synthetic.gcode", "digest":"synthetic", "info":null,
        "remote":"1", "attempted":true, "filename":"synthetic.gcode", "profiles":null
    }});
    let jobs_path = dir.path().join("jobs.json");
    std::fs::write(&jobs_path, serde_json::to_vec(&jobs).unwrap()).unwrap();
    backend.restore(&jobs_path).await.unwrap();
    let pending = json!({"one": {
        "printer":"test", "printer_kind":kind, "job_id":"one",
        "job_name":"Synthetic", "file_name":"synthetic.gcode", "file_size":42,
        "source":"synthetic.3mf", "outcome":"", "started_at":"2026-12-01T00:00:00Z",
        "ended_at":"", "duration_seconds":null, "estimate":null
    }});
    let pending_path = dir.path().join("history-pending.json");
    std::fs::write(&pending_path, serde_json::to_vec(&pending).unwrap()).unwrap();
    let safety =
        dutchman_print::safety::Safety::new(backend.clone()).with_history(dir.path().to_path_buf());
    safety
        .restore(&dir.path().join("safety.json"))
        .await
        .unwrap();
    // Verify this fixture reaches a failed observation, rather than silently
    // skipping reconciliation or returning a fabricated terminal state.
    let error = tokio::time::timeout(Duration::from_secs(90), backend.job("one"))
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(error, dutchman_print::backend::Error::Unavailable),
        "{kind}: {error}"
    );
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(90), safety.poll_history(false))
            .await
            .unwrap()
            .unwrap();
        safety.flush_history().await;
        let rows = dutchman_print::history::query(dir.path(), &Default::default())
            .await
            .unwrap();
        assert!(rows.is_empty(), "{kind}: {rows:?}");
        let after: Value = serde_json::from_slice(&std::fs::read(&pending_path).unwrap()).unwrap();
        assert_eq!(after, pending, "{kind}");
        backend.save(&jobs_path).await.unwrap();
        let after: Value = serde_json::from_slice(&std::fs::read(&jobs_path).unwrap()).unwrap();
        assert_eq!(after["one"]["job"]["state"], "printing", "{kind}");
        no_sent(&after);
        assert!(
            !after.to_string().to_lowercase().contains("not sent"),
            "{kind}: {after}"
        );
    }
    backend.shutdown().await.unwrap();
}
