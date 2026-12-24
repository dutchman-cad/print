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
        assert_eq!(String::from_utf8(second.stderr).unwrap().trim(), "dutchman-print: Another Dutchman Print service is using this data folder. Stop it first, or use another --data-dir. If you cannot find its window, look for dutchman-print in Task Manager (Windows) or Activity Monitor (macOS), or run pgrep dutchman-print (Linux). Wait until no print is running: without it, Print cannot stop a printer.");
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

// Exercise the real CLI and in-process HTTP router against the same journal.
#[tokio::test]
async fn history_edges_match_cli_http_summary_and_csv() {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt as _;
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap(),
        std::sync::Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut server = dutchman_print::ServerConfig::default();
    server.storage.data_dir = data.clone();
    let app = dutchman_print::router(std::sync::Arc::new(backend), server);
    let get = |uri: String| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap()
                .to_vec()
        }
    };
    let row = |id: &str, end: &str| {
        json!({
            "printer":"retired", "printer_kind":"simulated", "job_id":id,
            "job_name":"pièce, \"雪\"\r\nnext", "file_name":"雪,\"part\".3mf",
            "file_size":null, "source":null, "outcome":"done",
            "started_at":"2026-10-30T00:01:00Z", "ended_at":end,
            "duration_seconds":null, "estimate":null
        })
    };
    let rows = [
        row("before", "2026-10-30T00:00:59Z"),
        row("equal", "2026-10-29T20:01:00-04:00"),
        row("after", "2026-10-30T00:01:01Z"),
        // Appended last after the wall clock moved backwards.
        row("backwards", "2026-10-30T00:00:58Z"),
        row("no-end", ""),
    ];
    for count in [0, 1, rows.len()] {
        let journal = rows
            .iter()
            .take(count)
            .map(|r| format!("{r}\n"))
            .collect::<String>();
        std::fs::write(data.join("history.jsonl"), journal).unwrap();
        for (args, query, ids) in [
            (
                vec![],
                "",
                vec!["no-end", "backwards", "after", "equal", "before"],
            ),
            (
                vec!["--since", "2026-10-30T00:01:00Z"],
                "since=2026-10-30T00:01:00Z",
                vec!["after", "equal"],
            ),
            (
                vec!["--since", "2026-10-30T00:01:01Z"],
                "since=2026-10-30T00:01:01Z",
                vec!["after"],
            ),
            (
                vec!["--since", "2026-10-30T00:01:02Z"],
                "since=2026-10-30T00:01:02Z",
                vec![],
            ),
            (vec!["--printer", "unknown"], "printer=unknown", vec![]),
            (
                vec!["--printer", "retired", "--outcome", "done", "--limit", "1"],
                "printer=retired&outcome=done&limit=1",
                vec!["no-end"],
            ),
        ] {
            let text = success(
                cli(root.path(), &cfg)
                    .args(["history", "--json"])
                    .args(&args)
                    .output()
                    .unwrap(),
            );
            let actual: Value = serde_json::from_str(&text).unwrap();
            let http: Value =
                serde_json::from_slice(&get(format!("/api/v1/history?{query}")).await).unwrap();
            assert_eq!(actual, http);
            if count == rows.len() {
                assert_eq!(
                    actual
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|r| r["job_id"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    ids
                );
            } else if args.is_empty() {
                assert_eq!(
                    actual,
                    json!(rows.iter().take(count).rev().collect::<Vec<_>>())
                );
            }
            let csv = success(
                cli(root.path(), &cfg)
                    .args(["history", "--csv"])
                    .args(&args)
                    .output()
                    .unwrap(),
            );
            assert_eq!(
                csv.as_bytes(),
                get(format!("/api/v1/history?format=csv&{query}")).await
            );
            if count == rows.len() && args.is_empty() {
                assert!(
                    csv.contains(",\"pièce, \"\"雪\"\"\r\nnext\",\"雪,\"\"part\"\".3mf\",,,done,")
                );
                assert!(csv.ends_with("\r\n"));
            }
        }
        let summary: Value = serde_json::from_str(&success(
            cli(root.path(), &cfg)
                .args(["history", "--summary", "--json"])
                .output()
                .unwrap(),
        ))
        .unwrap();
        assert_eq!(
            summary,
            serde_json::from_slice::<Value>(&get("/api/v1/history/summary".into()).await).unwrap()
        );
        assert_eq!(summary["total"]["jobs"], count);
        assert_eq!(summary["total"]["timed_jobs"], 0);
        assert_eq!(summary["total"]["average_seconds"], Value::Null);
        if count == 0 {
            assert_eq!(summary["total"]["success_rate"], Value::Null);
        } else if count == rows.len() {
            assert_eq!(summary["total"]["last_finished_at"], "2026-10-30T00:01:01Z");
        }
    }
}

#[tokio::test]
async fn terminal_outcome_exports_match_cli_and_api() {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt as _;
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    // Mirror the durable outcomes of expiry after Stop, a Stop returning
    // Cancelled, and a burst of retried terminal writes. Lifecycle production
    // and deduplication are exercised in safety's synthetic backend tests.
    let mut journal = String::new();
    for (outcome, count) in [("done", 70), ("stopped", 2), ("cancelled", 1)] {
        for i in 0..count {
            journal.push_str(&format!(
                "{}\n",
                json!({
                    "printer":"one", "printer_kind":"simulated",
                    "job_id":format!("{outcome}-{i}"), "job_name":"part",
                    "file_name":"part.3mf", "file_size":1, "source":null,
                    "outcome":outcome, "started_at":"2026-10-01T00:00:00Z",
                    "ended_at":"2026-10-01T00:01:00Z", "duration_seconds":60,
                    "estimate":null
                })
            ));
        }
    }
    std::fs::write(data.join("history.jsonl"), journal).unwrap();
    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap(),
        std::sync::Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut server = dutchman_print::ServerConfig::default();
    server.storage.data_dir = data;
    let app = dutchman_print::router(std::sync::Arc::new(backend), server);
    let get = |uri: String| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap()
                .to_vec()
        }
    };
    for (outcome, count) in [("done", 70), ("stopped", 2), ("cancelled", 1)] {
        let csv = success(
            cli(root.path(), &cfg)
                .args([
                    "history",
                    "--csv",
                    "--printer",
                    "one",
                    "--outcome",
                    outcome,
                    "--since",
                    "2026-10-01T00:01:00Z",
                    "--limit",
                    "10000",
                ])
                .output()
                .unwrap(),
        );
        assert_eq!(csv.as_bytes(), get(format!("/api/v1/history?format=csv&printer=one&outcome={outcome}&since=2026-10-01T00:01:00Z&limit=10000")).await);
        assert_eq!(csv.lines().count(), count + 1);
        let mut ids = std::collections::HashSet::new();
        for row in csv.lines().skip(1) {
            assert_eq!(row.split(',').nth(7), Some(outcome));
            assert!(ids.insert(row.split(',').nth(2).unwrap()));
        }
    }
    let summary: Value = serde_json::from_str(&success(
        cli(root.path(), &cfg)
            .args([
                "history",
                "--summary",
                "--json",
                "--printer",
                "one",
                "--since",
                "2026-10-01T00:01:00Z",
            ])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        summary,
        serde_json::from_slice::<Value>(
            &get("/api/v1/history/summary?printer=one&since=2026-10-01T00:01:00Z".into()).await
        )
        .unwrap()
    );
    for totals in [&summary["total"], &summary["printers"][0]] {
        assert_eq!(totals["jobs"], 73);
        assert_eq!(totals["done"], 70);
        assert_eq!(totals["stopped"], 2);
        assert_eq!(totals["cancelled"], 1);
        assert_eq!(totals["ran"], 73);
        assert_eq!(totals["timed_jobs"], 73);
        assert_eq!(totals["total_seconds"], 4380);
        assert_eq!(totals["average_seconds"], 60.0);
    }
}

#[test]
fn history_unresolved_text_matches_documented_examples() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut journal = String::new();
    for (outcome, name, end) in [
        ("ended", "Gear", "2026-10-02T01:00:00Z"),
        (
            "unresolved_after_restart",
            "Bracket",
            "2026-10-03T01:00:00Z",
        ),
    ] {
        let row = serde_json::json!({
            "printer": "bench", "printer_kind": "simulated",
            "job_id": name, "job_name": name, "file_name": "part.3mf",
            "file_size": null, "source": null, "outcome": outcome,
            "started_at": null, "ended_at": end,
            "duration_seconds": null, "estimate": null
        });
        journal.push_str(&format!("{row}\n"));
    }
    std::fs::write(data.join("history.jsonl"), journal).unwrap();
    let actual = success(cli(root.path(), &cfg).arg("history").output().unwrap());
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for source in ["docs/print.md", "docs/farm.md", "docs/print-api.md"] {
        let markdown = std::fs::read_to_string(docs.join(source)).unwrap();
        let example = markdown
            .split_once("For example, plain-text `history` output for two unresolved records is:\n\n```text\n")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0;
        assert_eq!(actual.replace("\r\n", "\n"), example, "{source}");
    }
}

#[tokio::test]
async fn history_display_outcomes_filter_cli_and_api_without_changing_codes() {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt as _;

    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut journal = String::new();
    for outcome in ["ended", "unresolved_after_restart", "done"] {
        journal.push_str(&format!(
            "{}\n",
            json!({
                "printer":"one", "printer_kind":"simulated", "job_id":outcome,
                "job_name":"part", "file_name":"part.3mf", "file_size":1,
                "source":null, "outcome":outcome, "started_at":null,
                "ended_at":"2026-10-01T00:01:00Z", "duration_seconds":null,
                "estimate":null
            })
        ));
    }
    std::fs::write(data.join("history.jsonl"), journal).unwrap();
    let table = success(
        cli(root.path(), &cfg)
            .args(["history", "--summary"])
            .output()
            .unwrap(),
    );
    let mut lines = table.lines();
    let header = lines.next().unwrap();
    assert!(header.contains("UNRESOLVED  UNRESOLVED AFTER RESTART"));
    assert!(!header.split_whitespace().any(|word| word == "ENDED"));
    for printer in ["one", "TOTAL"] {
        let row = lines.next().unwrap();
        let counts: Vec<_> = row.split_whitespace().take(8).collect();
        assert_eq!(counts, [printer, "3", "1", "0", "0", "0", "1", "1"]);
    }
    assert!(lines.next().is_none());
    let summary: Value = serde_json::from_str(&success(
        cli(root.path(), &cfg)
            .args(["history", "--summary", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    for totals in [&summary["total"], &summary["printers"][0]] {
        assert_eq!(totals["ended"], 1);
        assert_eq!(totals["unresolved_after_restart"], 1);
        assert!(totals.get("unresolved").is_none());
        assert!(totals.get("unresolved after restart").is_none());
    }
    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap(),
        std::sync::Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut server = dutchman_print::ServerConfig::default();
    server.storage.data_dir = data;
    let app = dutchman_print::router(std::sync::Arc::new(backend), server);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/history/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(summary, serde_json::from_slice::<Value>(&body).unwrap());
    for (filter, encoded, code) in [
        ("unresolved", "unresolved", "ended"),
        ("ended", "ended", "ended"),
        (
            "unresolved after restart",
            "unresolved%20after%20restart",
            "unresolved_after_restart",
        ),
        (
            "unresolved_after_restart",
            "unresolved_after_restart",
            "unresolved_after_restart",
        ),
        ("done", "done", "done"),
    ] {
        for csv in [false, true] {
            let format = if csv { "--csv" } else { "--json" };
            let output = success(
                cli(root.path(), &cfg)
                    .args(["history", "--outcome", filter, format])
                    .output()
                    .unwrap(),
            );
            let uri = format!(
                "/api/v1/history?outcome={encoded}&format={}",
                if csv { "csv" } else { "json" }
            );
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            if csv {
                assert_eq!(output.as_bytes(), body.as_ref());
                assert_eq!(output.lines().count(), 2);
                assert_eq!(output.lines().nth(1).unwrap().split(',').nth(7), Some(code));
            } else {
                let rows: Value = serde_json::from_str(&output).unwrap();
                assert_eq!(rows, serde_json::from_slice::<Value>(&body).unwrap());
                assert_eq!(rows.as_array().unwrap().len(), 1);
                assert_eq!(rows[0]["outcome"], code);
                assert_eq!(rows[0]["job_id"], code);
            }
        }
    }
}

#[tokio::test]
async fn history_filament_and_safe_cells_match_in_cli_and_api() {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt as _;

    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), "simulated");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut journal = String::new();
    for (id, outcome, estimate) in [
        ("1", "done", json!({"filament_g": 41.5})),
        ("2", "done", Value::Null),
        ("3", "stopped", json!({"filament_g": 100.0})),
    ] {
        journal.push_str(&format!(
            "{}\n",
            json!({
                "printer":"one", "printer_kind":"simulated", "job_id":id,
                "job_name":"=1+1", "file_name":" =1+1.3mf", "file_size":1,
                "source":"part.stl", "outcome":outcome, "started_at":null,
                "ended_at":"2026-10-01T00:01:00Z", "duration_seconds":null,
                "estimate":estimate
            })
        ));
    }
    std::fs::write(data.join("history.jsonl"), journal).unwrap();
    let run = |args: &[&str]| success(cli(root.path(), &cfg).args(args).output().unwrap());
    let table = run(&["history", "--summary"]);
    assert_eq!(table.matches("  41.5 g from 1 of 2 jobs").count(), 2);
    let csv = run(&["history", "--csv"]);
    assert_eq!(
        csv.matches(",'=1+1,' =1+1.3mf,1,part.stl,").count(),
        3,
        "{csv}"
    );
    let summary = run(&["history", "--summary", "--json"]);

    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap(),
        std::sync::Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut server = dutchman_print::ServerConfig::default();
    server.storage.data_dir = data;
    let app = dutchman_print::router(std::sync::Arc::new(backend), server);
    let mut bodies = Vec::new();
    for uri in ["/api/v1/history?format=csv", "/api/v1/history/summary"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        bodies.push(
            axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap(),
        );
    }
    assert_eq!(csv.as_bytes(), bodies[0].as_ref());
    let api: Value = serde_json::from_slice(&bodies[1]).unwrap();
    assert_eq!(api, serde_json::from_str::<Value>(&summary).unwrap());
    assert_eq!(api["total"]["estimated_filament_g"], 41.5);
    assert_eq!(api["total"]["filament_jobs"], 1);
}
