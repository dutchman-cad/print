//! CLI JSON output and error reporting, driven through the binary with the
//! simulated backend or an empty fleet. No printer or network host is contacted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]
use serde_json::Value;
use std::process::{Command, Stdio};

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::*;

#[test]
fn json_command_failure_matrix() {
    let rows: &[&[&str]] = &[
        &["printers", "--json"],
        &["history", "--json"],
        &["history", "--summary", "--json"],
        &["check", "demo", "--json"],
        &["fingerprint", "demo", "--json"],
        &["print", "part.3mf", "--printer", "demo", "--json"],
        &["status", "missing"],
        &["cancel", "missing", "--yes"],
        &["stop", "demo", "--yes"],
        &["pause", "demo", "--yes"],
        &["resume", "demo", "--yes"],
        &["queue", "add", "part.3mf", "--printer", "demo"],
        &["queue", "list"],
        &["queue", "remove", "missing"],
        &["queue", "move", "missing", "0"],
        &["queue", "proposals"],
        &["queue", "dispatch", "missing", "--printer", "demo", "--yes"],
    ];
    for row in rows {
        for bad_arguments in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let cfg = root.path().join("missing.toml");
            let mut args = row.to_vec();
            // An invalid URL refuses queue operations without contacting a host.
            if args.first() == Some(&"queue") {
                args.splice(1..1, ["--server", "invalid", "--json"]);
            }
            if bad_arguments {
                args.push("--invalid-option");
            }
            let out = run(root.path(), &cfg, &args);
            assert_eq!(
                out.status.code(),
                Some(if bad_arguments { 2 } else { 1 }),
                "{args:?}"
            );
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(value.get("sent").is_none(), "{args:?}: {value}");
            assert!(
                value["error"].as_str().is_some_and(|s| !s.is_empty()),
                "{args:?}: {value}"
            );
            assert!(!out.stderr.is_empty(), "{args:?}");
        }
    }
}

#[test]
fn json_simulated_success_and_offline_matrix() {
    for offline in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = {offline}\n"));
        for (args, field) in [
            (vec!["printers", "--json"], None),
            (vec!["history", "--json"], None),
            (vec!["history", "--summary", "--json"], Some("total")),
            (vec!["check", "demo", "--json"], Some("printer")),
        ] {
            let out = run(root.path(), &cfg, &args);
            assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            if let Some(field) = field {
                assert!(value.get(field).is_some(), "{args:?}: {value}");
            } else {
                assert!(value.is_array(), "{args:?}");
            }
        }
    }
}

#[test]
fn json_job_action_success_and_refusal_matrix() {
    for action in ["status", "pause", "resume", "cancel", "stop"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let id = start(root.path(), &cfg);
        if action == "resume" {
            json(run(root.path(), &cfg, &["pause", "demo", "--yes"]));
        }
        let args = match action {
            "status" => vec![action, id.as_str()],
            "cancel" => vec![action, id.as_str(), "--yes"],
            _ => vec![action, "demo", "--yes"],
        };
        let out = run(root.path(), &cfg, &args);
        assert_eq!(out.status.code(), Some(0), "{action}: {}", stderr(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(value.get("id").is_some(), "{action}: {value}");
        if action != "status" {
            let out = run(root.path(), &cfg, &[action, "missing"]);
            assert_eq!(out.status.code(), Some(1));
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(value["error"].is_string());
            assert!(!out.stderr.is_empty());
        }
    }
}

#[test]
fn json_print_prepare_refusal_and_offline_matrix() {
    for (offline, start_requested, code) in [(false, false, 0), (false, true, 1), (true, false, 1)]
    {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = {offline}\n"));
        let part = root.path().join("part.3mf");
        model(&part);
        let mut args = vec![
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ];
        if start_requested {
            args.push("--yes");
        }
        let out = run(root.path(), &cfg, &args);
        assert_eq!(out.status.code(), Some(code), "{}", stderr(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if code == 0 {
            assert_eq!(value["state"], "ready");
            assert!(value["estimate"].is_object());
        } else {
            assert!(value["error"].is_string());
            assert!(!out.stderr.is_empty());
        }
    }
}

/// The printer already acted, so stdout keeps that result and adds no second document.
#[test]
fn failed_save_after_an_action_keeps_one_json_document() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    start(root.path(), &cfg);
    let saved = std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("simulation-")
                && name.ends_with(".json")
                && name.len() == "simulation-".len() + 16 + ".json".len()
        })
        .unwrap();
    // A folder in the way of the temporary file makes the final save fail.
    std::fs::create_dir(saved.with_extension("new")).unwrap();
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value.get("id").is_some(), "{value}");
    assert!(stderr(&out).contains("Cannot save simulated jobs."));
}

fn documented_cli_errors() -> Vec<Value> {
    let guide = include_str!("../../../docs/print.md");
    let section = guide
        .split("JSON output has exactly one document")
        .nth(1)
        .unwrap()
        .split("`print` accepts")
        .next()
        .unwrap();
    section
        .split("```json\n")
        .skip(1)
        .map(|block| serde_json::from_str(block.split("```").next().unwrap()).unwrap())
        .collect()
}

// Unsupported Stop is refused before telemetry; no listener or printer is needed.
#[test]
fn json_not_sent_is_typed_and_keeps_message_and_exit_code() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(
        root.path(),
        "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n",
    );
    let message = "Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban.";
    // Exercise both normal persistence and Stop's bypass of unusable storage.
    for blocked_storage in [false, true] {
        let data = root
            .path()
            .join(if blocked_storage { "blocked" } else { "normal" });
        if blocked_storage {
            std::fs::write(&data, b"keep").unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&cfg)
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(Stdio::null())
            .arg("--data-dir")
            .arg(&data)
            .args(["stop", "demo", "--yes"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            documented_cli_errors()[0],
        );
        assert_eq!(
            stderr(&out).trim(),
            format!("dutchman-print: {message}\nNothing was sent to the printer.")
        );
    }
}

#[test]
fn ordinary_backend_refusal_does_not_claim_nothing_was_sent() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].is_string());
    assert!(value.get("sent").is_none());
}

#[test]
fn not_sent_cli_controls_leave_no_history_receipt_or_queue() {
    for action in ["pause", "resume"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        // An idle printer refuses the confirmation itself; the refusal never claims a send.
        assert!(reply["error"].is_string(), "{action}: {reply}");
        assert_ne!(reply["sent"], true, "{action}: {reply}");
        let data = root.path().join("data");
        assert!(!data.join("history.jsonl").exists(), "{action}");
        assert!(!data.join("queue.json").exists(), "{action}");
        if data.is_dir() {
            assert!(
                !std::fs::read_dir(&data).unwrap().any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("stop-")),
                "{action}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_service_errors_and_summaries_are_bounded() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hostile = format!("fault\u{1b}\t\r\u{85}\né{}", "é".repeat(40_000));
    let expected = dutchman_print::terminal_text(&hostile);
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let message = hostile.clone();
        async move {
            if uri.path().ends_with("/confirmations") {
                (
                    axum::http::StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "id": "synthetic", "summary": message
                    })),
                )
            } else {
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::json!({"error": message})),
                )
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let mut command = cli(root.path(), &cfg);
    command.args([
        "queue",
        "--server",
        &format!("http://{address}"),
        "dispatch",
        "synthetic",
        "--printer",
        "demo",
        "--bed-clear",
        "--yes",
    ]);
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        tokio::task::spawn_blocking(move || command.output().unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!("{expected}\ndutchman-print: {expected}\n")
    );
    assert!(expected.len() <= dutchman_print::error_reply::MAX_BYTES - 64);
    assert!(expected.len() > 60_000);
    assert!(expected.chars().all(|ch| !ch.is_control() || ch == '\n'));
    server.abort();
}

#[test]
fn simulated_plain_control_refusals_identify_not_sent() {
    for action in ["pause", "resume"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        // An idle printer refuses the confirmation itself, which makes no delivery claim.
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
        if action == "pause" {
            // A job Print did not start passes the confirmation, then the backend
            // refuses before anything is written.
            let external = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
            let out = run(root.path(), &external, &[action, "demo", "--yes"]);
            assert_eq!(out.status.code(), Some(1));
            assert!(stderr(&out)
                .lines()
                .any(|line| line == "Nothing was sent to the printer."));
        }
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn documented_uncertain_cli_error_and_escaped_size_cap() {
    let examples = documented_cli_errors();
    assert_eq!(examples.len(), 2);
    assert!(examples[1]["error"].is_string());
    assert!(examples[1].get("sent").is_none());
    // Forward a synthetic uncertain backend reply, then an oversized reply with
    // escaping and multibyte characters, through the real queue CLI.
    for reply in [
        examples[1].clone(),
        serde_json::json!({"error": "\"\\\n\u{1f}é".repeat(20_000), "sent": false}),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let response = reply.clone();
        let app = axum::Router::new().fallback(move || {
            let response = response.clone();
            async move { (axum::http::StatusCode::BAD_REQUEST, axum::Json(response)) }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let mut command = cli(root.path(), &cfg);
        command.args([
            "queue",
            "--json",
            "--server",
            &format!("http://{address}"),
            "list",
        ]);
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            tokio::task::spawn_blocking(move || command.output().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
        if reply.get("sent").is_none() {
            assert_eq!(actual, examples[1]);
        } else {
            assert_eq!(actual.as_object().unwrap().len(), 2);
            assert_eq!(actual["sent"], false);
            let prefix = actual["error"].as_str().unwrap();
            assert!(reply["error"].as_str().unwrap().starts_with(prefix));
            let encoded = serde_json::to_vec(&actual).unwrap();
            assert!(encoded.len() <= 65_536);
            assert!(encoded.len() > 65_400);
        }
        server.abort();
    }
}

#[test]
fn plain_cancel_distinguishes_ended_job_from_unavailable_backend() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let id = start(root.path(), &cfg);
    assert!(run(root.path(), &cfg, &["cancel", &id, "--yes"])
        .status
        .success());
    // An ended job is refused at the confirmation, before any backend call.
    let out = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out)
        .contains("This action is not possible now. Read fresh status and check bed clearance."));
    assert_ne!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["sent"],
        true
    );
    let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
    let out = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).contains("Nothing was sent to the printer."));
}

#[test]
fn plain_start_refusal_does_not_claim_known_delivery() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}fault = 'error'\n"));
    let part = root.path().join("part.3mf");
    model(&part);
    let out = cli(root.path(), &cfg)
        .arg("print")
        .arg(&part)
        .args(["--printer", "demo", "--bed-clear", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).contains("Nothing was sent to the printer."));
}

#[test]
fn documented_argument_error_matches_binary() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let out = run(root.path(), &cfg, &["status"]);
    assert_eq!(out.status.code(), Some(2));
    let guide = include_str!("../../../docs/print.md");
    let example = guide
        .split("Invalid arguments return `")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    let expected: Value = serde_json::from_str(example).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        expected
    );
}

#[test]
fn simulated_external_control_scenario_reports_nothing_sent() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
    // A running job Print did not start can be paused only on the printer: the backend
    // refuses before writing. Resume needs a paused job, so its confirmation refuses.
    let out = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("Nothing was sent to the printer."));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["sent"], false);
    let out = run(root.path(), &cfg, &["resume", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].is_string(), "{value}");
    assert_ne!(value["sent"], true, "{value}");
}

#[test]
fn simulated_external_stop_scenario_requires_confirmation_and_reports_idle() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert!(stderr(&out).contains("Stop printing 'Part' on Demo"));
    assert_eq!(json(out)["state"], "idle");
}

// Pin process codes independently of error wording and the success-only JSON helper.
#[test]
fn control_delivery_outcomes_share_failure_code() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}pause_uncertain = true\n"));
    let id = start(root.path(), &cfg);
    let uncertain = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(uncertain.status.code(), Some(1), "{}", stderr(&uncertain));
    let reply: Value = serde_json::from_slice(&uncertain.stdout).unwrap();
    assert_eq!(
        reply["error"],
        "The simulated pause outcome is uncertain. Read fresh status before another action."
    );
    assert!(reply.get("sent").is_none());

    let success = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(success.status.code(), Some(0), "{}", stderr(&success));
    assert_eq!(
        serde_json::from_slice::<Value>(&success.stdout).unwrap()["state"],
        "cancelled"
    );

    let not_sent = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(not_sent.status.code(), Some(1), "{}", stderr(&not_sent));
    // The ended job's printer is idle, so the confirmation refuses; that never claims a send.
    let reply: Value = serde_json::from_slice(&not_sent.stdout).unwrap();
    assert!(reply["error"].is_string(), "{reply}");
    assert_ne!(reply["sent"], true, "{reply}");
}

#[test]
fn simulated_uncertain_pause_scenario_keeps_stop_and_cancel_available() {
    for action in ["stop", "cancel"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}pause_uncertain = true\n"));
        let id = start(root.path(), &cfg);
        let out = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            value["error"],
            "The simulated pause outcome is uncertain. Read fresh status before another action."
        );
        assert!(value.get("sent").is_none());
        assert_eq!(state(root.path(), &cfg, &id), "printing");
        let target = if action == "stop" { "demo" } else { &id };
        let outcome = json(run(root.path(), &cfg, &[action, target, "--yes"]));
        assert_eq!(
            outcome["state"],
            if action == "stop" {
                "idle"
            } else {
                "cancelled"
            }
        );
        assert_eq!(state(root.path(), &cfg, &id), "cancelled");
    }
}

#[test]
fn snapmaker_plain_controls_report_not_sent_without_connecting() {
    for kind in ["snapmaker-2", "snapmaker-j1"] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), &format!(
            "[backend]\nkind='printers'\nslice=false\n{PRINTER}kind='{kind}'\nhost='127.0.0.1'\nport={}\n",
            listener.local_addr().unwrap().port()
        ));
        for action in ["stop", "pause", "resume"] {
            let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            assert!(
                stderr(&out).contains("control is not supported yet"),
                "{}",
                stderr(&out)
            );
            assert!(
                stderr(&out)
                    .lines()
                    .any(|line| line == "Nothing was sent to the printer."),
                "{}",
                stderr(&out)
            );
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }
}

#[test]
fn tracked_job_report_uses_glossary_labels_and_preserves_json_codes() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let id = prepared(root.path(), &cfg);
    let saved = std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("simulation-")
                && path.extension().is_some_and(|ext| ext == "json")
                // The safety state sits beside the job state; only the jobs file holds the id.
                && std::fs::read(path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|value| value.get(&id).and_then(|v| v.get("job")).is_some())
        })
        .unwrap();
    let original: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    for (code, label) in [
        ("ready", "ready"),
        ("printing", "printing"),
        ("paused", "paused"),
        ("done", "done"),
        ("cancelled", "cancelled"),
        ("failed", "failed"),
        ("ended", "unresolved"),
    ] {
        let mut stored = original.clone();
        stored[&id]["job"]["state"] = code.into();
        stored[&id]["job"]["estimate"]["seconds"] = 86400.into();
        stored[&id]["since"] = Value::Null;
        private(&saved, &serde_json::to_string(&stored).unwrap());
        let text = json(run(root.path(), &cfg, &["status", &id]));
        let machine = json(run(root.path(), &cfg, &["status", &id, "--json"]));
        assert_eq!(text["state"], label, "text {code}");
        assert_eq!(machine["state"], code, "machine {code}");
        let persisted: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
        assert_eq!(persisted[&id]["job"]["state"], code, "persisted {code}");
    }
}

#[test]
fn farm_stop_script_command_and_json_match_binary() {
    let guide = include_str!("../../../docs/farm.md");
    let command = guide
        .split("reply=$(dutchman-print ")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap();
    assert!(guide.contains("[ \"$code\" -eq 1 ]"));
    assert!(guide.contains("[ \"$code\" -eq 2 ]"));
    assert!(guide.contains("type == \"object\" and .sent == false"));
    assert!(guide.contains("Errors use `error`"));
    let args: Vec<_> = command.split_whitespace().collect();
    assert_eq!(args, ["--config", "config.toml", "stop", "mini", "--yes"]);
    for scenario in ["not_sent", "unknown", "success"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = match scenario {
            "not_sent" => config(
                root.path(),
                "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n",
            ),
            "unknown" => simulated(root.path(), &format!("{PRINTER}offline = true\n")),
            _ => simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n")),
        };
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .args(args.iter().map(|arg| match *arg {
                "config.toml" => cfg.as_os_str(),
                "mini" => std::ffi::OsStr::new("demo"),
                other => std::ffi::OsStr::new(other),
            }))
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if scenario == "success" {
            assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
            assert_eq!(value["state"], "idle");
        } else {
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            assert!(value["error"].is_string());
            if scenario == "not_sent" {
                assert_eq!(value["sent"], false);
            } else {
                assert!(value.get("sent").is_none());
            }
        }
    }
}

#[test]
fn argument_errors_exit_two_before_loading_config() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("missing.toml");
    let cases: &[&[&str]] = &[
        &["no-such-command"],
        &["--no-such-option"],
        &["print"],
        &["serve", "--confirmation-seconds", "not-a-number"],
    ];
    for args in cases {
        let out = run(root.path(), &cfg, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(!out.stderr.is_empty(), "{args:?}");
        // Commands whose output is always JSON also give the documented error document.
        if args == &["print"] {
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                value,
                serde_json::json!({"error": "Invalid command arguments. Read stderr for usage."}),
                "{args:?}"
            );
        } else {
            assert!(out.stdout.is_empty(), "{args:?}");
        }
    }
}
