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

#[tokio::test]
async fn device_printer_ids_get_portable_status_report_names() {
    use dutchman_print::simulated::{Simulated, SystemClock};
    use std::sync::Arc;
    for id in ["CON", "NUL", "COM1", "LPT1"] {
        let config = toml::from_str(&format!(
            "[backend]\nkind='simulated'\n[[printers]]\nid='{id}'\nname='Synthetic'\nmodel='Synthetic'\n"
        )).unwrap();
        let backend = Simulated::new(config, Arc::new(SystemClock::default())).unwrap();
        let dir = tempfile::tempdir().unwrap();
        dutchman_print::check::read(&backend, id, Some(dir.path()))
            .await
            .unwrap();
        for step in 1..=2 {
            let bytes = std::fs::read(dir.path().join(format!("{id}-{step}.json"))).unwrap();
            let report: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(report["id"], id);
        }
    }
}
