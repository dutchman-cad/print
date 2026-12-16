//! Exercise read-only checklist reports through the CLI using synthetic printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use serde_json::Value;
use std::process::{Command, Stdio};

const SECRETS: [&str; 3] = [
    "check-fake-api-key-98ac",
    "check-fake-password-72bd",
    "private-external-job-41ce.gcode",
];

fn assert_redacted(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    for secret in SECRETS {
        assert!(!text.contains(secret), "Private config value leaked");
    }
}

#[test]
fn simulated_check_json_and_saved_reads_are_complete_and_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let cases = [
        ("idle", "", "idle", None),
        (
            "offline",
            "offline = true",
            "offline",
            Some("The simulated printer is offline."),
        ),
        (
            "attention",
            "fault = \"attention\"",
            "attention",
            Some("The simulated printer needs attention."),
        ),
        (
            "external",
            "external_job = \"private-external-job-41ce.gcode\"",
            "printing",
            None,
        ),
    ];
    let mut config = String::from("[backend]\nkind = \"simulated\"\n");
    for (id, scenario, _, _) in cases {
        config.push_str(&format!(
            "\n[[printers]]\nid = \"{id}\"\nname = \"Checklist {id}\"\nmodel = \"Synthetic\"\napi_key = \"{}\"\npassword = \"{}\"\n{scenario}\n",
            SECRETS[0], SECRETS[1]
        ));
    }
    // Create with private permissions before writing any credentials.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    use std::io::Write as _;
    options
        .open(&config_path)
        .unwrap()
        .write_all(config.as_bytes())
        .unwrap();

    for (id, _, state, detail) in cases {
        let out = dir.path().join(id);
        let output = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config_path)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["check", id, "--json", "--out"])
            .arg(&out)
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_redacted(&output.stdout);
        assert_redacted(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "scenario {id}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["printer"].as_str(), Some(id));
        assert_eq!(report["budget_ms"].as_u64(), Some(4000));
        assert_eq!(report["stable_state"].as_bool(), Some(true));
        for field in ["estimate_present", "estimate"] {
            assert!(report.get(field).unwrap().is_null());
        }
        let reads = report["reads"].as_array().unwrap();
        assert_eq!(reads.len(), 2);
        for (index, read) in reads.iter().enumerate() {
            assert_eq!(read["step"].as_u64(), Some(index as u64 + 1));
            let elapsed = read["elapsed_ms"].as_u64().unwrap();
            assert_eq!(read["within_budget"].as_bool(), Some(elapsed <= 4000));
            let status = read["status"].as_object().unwrap();
            assert_eq!(status["id"].as_str(), Some(id));
            assert_eq!(
                status["name"].as_str(),
                Some(format!("Checklist {id}").as_str())
            );
            assert_eq!(status["model"].as_str(), Some("Synthetic"));
            assert_eq!(status["state"].as_str(), Some(state));
            assert!(status["controls"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_string));
            if let Some(detail) = detail {
                assert_eq!(status["detail"].as_str(), Some(detail));
            } else {
                assert!(!status.contains_key("detail"));
            }
            for (field, temperature) in [("nozzle_temperature", 210.0), ("bed_temperature", 60.0)] {
                if id == "external" {
                    assert_eq!(status[field].as_f64(), Some(temperature));
                } else {
                    assert!(!status.contains_key(field));
                }
            }
            for field in ["job_id", "job_name", "job_path"] {
                assert!(!status.contains_key(field));
            }
            let bytes = std::fs::read(out.join(format!("{id}-{}.json", index + 1))).unwrap();
            assert_redacted(&bytes);
            let saved: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(saved, read["status"]);
        }
        let mut names: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                std::ffi::OsString::from(format!("{id}-1.json")),
                std::ffi::OsString::from(format!("{id}-2.json"))
            ]
        );
    }
}

fn private_config(path: &std::path::Path, text: &str) {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn run_check(config: &std::path::Path, id: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .args(["check", id, "--json"])
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn network_config(url: &str) -> String {
    format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nid='bad'\nname='Bad'\nmodel='Synthetic'\nkind='octoprint'\nurl='{url}'\napi_key='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n",
        SECRETS[0]
    )
}

#[test]
fn http_check_names_login_html_wrong_kind_and_stalled_reply_without_writes() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    for (scenario, reply, message) in [
        ("login", Some(("401 Unauthorized", SECRETS[0])), "Authentication failed. Check OctoPrint API key permissions."),
        ("html", Some(("200 OK", "<html>check-fake-api-key-98ac</html>")), "Printer returned invalid JSON. Check the API URL; an HTML login page is not a printer API."),
        ("kind", Some(("200 OK", "{}")), "Reply is not OctoPrint telemetry. Check the configured printer kind and API URL."),
        ("stall", None, "Printer reply timed out. Check connectivity and the printer API."),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut requests = Vec::new();
            while requests.len() < 2 && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_read_timeout(Some(Duration::from_secs(12))).unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(request.len() < 16384);
                    assert_eq!(stream.read(&mut byte).unwrap(), 1);
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /api/connection HTTP/1.1\r\n"));
                requests.push(request);
                if let Some((code, body)) = reply {
                    write!(stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    stream.flush().unwrap();
                }
                // Drain before closing, including the client disconnect after a timeout.
                let mut rest = Vec::new();
                stream.read_to_end(&mut rest).unwrap();
                assert!(rest.is_empty());
            }
            assert_eq!(requests.len(), 2);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        private_config(&path, &network_config(&format!("http://{address}")));
        let output = run_check(&path, "bad");
        server.join().unwrap();
        assert_eq!(output.status.code(), Some(0), "{scenario}");
        assert_redacted(&output.stdout);
        assert_redacted(&output.stderr);
        assert!(!String::from_utf8_lossy(&output.stdout).contains(&address.to_string()));
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        for read in report["reads"].as_array().unwrap() {
            assert_eq!(read["status"]["state"], "offline");
            assert_eq!(read["status"]["detail"], message, "{scenario}");
        }
    }
}

#[test]
fn refused_connection_reports_both_configured_bad_printers() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut config = network_config(&format!("http://{address}"));
    let second = config
        .split("[[printers]]")
        .nth(1)
        .unwrap()
        .replace("id='bad'", "id='other'");
    config.push_str(&format!("\n[[printers]]{second}"));
    private_config(&path, &config);
    for id in ["bad", "other"] {
        let output = run_check(&path, id);
        assert_eq!(output.status.code(), Some(0));
        assert_redacted(&output.stdout);
        assert_redacted(&output.stderr);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["printer"], id);
        for read in report["reads"].as_array().unwrap() {
            assert_eq!(
                read["status"]["detail"],
                "Printer connection was refused. Check its port and enable the printer API."
            );
        }
    }
}

#[test]
fn configuration_failures_name_the_next_step_without_secrets_or_requests() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing-key-config.toml");
    let output = run_check(&path, "bad");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("Cannot open config file. Check that it exists and is readable."));
    assert_redacted(&output.stderr);
    // A directory is unreadable as configuration even for privileged test runners.
    let output = run_check(dir.path(), "bad");
    assert_eq!(output.status.code(), Some(1));
    assert_redacted(&output.stderr);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("Choose a config file that is a regular file.")
            || error.contains("Cannot open config file. Check that it exists and is readable.")
    );
    assert!(!error.contains(&dir.path().display().to_string()));
    for (name, config, message) in [
        (
            "kind",
            network_config("http://127.0.0.1:1").replace("kind='octoprint'", "kind='wrong'"),
            "Set each printer kind to one of:",
        ),
        (
            "profile",
            network_config("http://127.0.0.1:1").replace("print_profile='Draft'\n", ""),
            "Set printer, print, and filament profiles for each printer.",
        ),
    ] {
        let path = dir.path().join(format!("{name}.toml"));
        private_config(&path, &config);
        let output = run_check(&path, "bad");
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        assert_redacted(&output.stdout);
        assert_redacted(&output.stderr);
    }
}
