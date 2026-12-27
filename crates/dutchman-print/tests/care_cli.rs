//! Entirely synthetic local care commands; no service or printer connection.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use serde_json::{json, Value};
use std::{
    path::Path,
    process::{Command, Output},
};
fn fixture() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.lane/care-cli-tests");
    std::fs::create_dir_all(&root).unwrap();
    let dir = tempfile::tempdir_in(root).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Synthetic'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    dir
}
fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    cmd.arg("--config")
        .arg(root.join("config.toml"))
        .arg("--data-dir")
        .arg(root.join("data"));
    cmd
}
fn run(root: &Path, args: &[&str]) -> Value {
    let output = command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn care_cli_commands_json_printers_and_errors() {
    let root = fixture();
    let root = root.path();
    let a = run(
        root,
        &[
            "care",
            "add",
            "--printer",
            "bench",
            "--name",
            "Nozzle",
            "--hours",
            "1",
            "--json",
        ],
    );
    let id = a["id"].as_str().unwrap();
    assert_eq!(
        run(root, &["care", "list", "--due", "--json"])["tasks"],
        json!([])
    );
    let record = json!({"printer":"bench","printer_kind":"simulated","job_id":"synthetic-job","outcome":"done","started_at":"2026-12-01T00:00:00Z","ended_at":"2026-12-01T01:00:00Z","duration_seconds":3600});
    std::fs::write(root.join("data/history.jsonl"), format!("{record}\n")).unwrap();
    // The care list catches up on prints that ended while no service ran. The printer list
    // only shows what is already counted, so it never waits for the history.
    assert_eq!(
        run(root, &["care", "list", "--due", "--json"])["tasks"][0]["due"],
        true
    );
    assert_eq!(
        run(root, &["printers", "--json"])[0]["care_due"],
        json!(["Nozzle"])
    );
    let text = command(root).arg("printers").output().unwrap();
    assert!(String::from_utf8_lossy(&text.stdout).contains("Care due: Nozzle"));
    assert_eq!(
        run(root, &["care", "list", "--json"])["tasks"][0]["due"],
        true
    );
    run(
        root,
        &["care", "done", id, "--note", "Checked cold", "--json"],
    );
    assert_eq!(
        run(root, &["care", "log", "--printer", "bench", "--json"])[0]["note"],
        "Checked cold"
    );
    assert_eq!(
        run(root, &["care", "list", "--due", "--json"])["tasks"],
        json!([])
    );
    let before = std::fs::read(root.join("data/care.json")).unwrap();
    assert!(
        run(root, &["care", "suggest", "--printer", "bench", "--json"])["note"]
            .as_str()
            .unwrap()
            .contains("General habits")
    );
    assert_eq!(before, std::fs::read(root.join("data/care.json")).unwrap());
    assert_eq!(run(root, &["care", "remove", id, "--json"]), Value::Null);
    for args in [
        vec![
            "care",
            "add",
            "--printer",
            "missing",
            "--name",
            "Nozzle",
            "--hours",
            "1",
            "--json",
        ],
        vec![
            "care",
            "add",
            "--printer",
            "bench",
            "--name",
            "Nozzle",
            "--hours",
            "0",
            "--json",
        ],
    ] {
        let output = command(root).args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(serde_json::from_slice::<Value>(&output.stdout)
            .unwrap()
            .get("error")
            .is_some());
    }
}
#[test]
fn care_cli_two_process_writers() {
    let root = fixture();
    // Establish the private data directory without a service or printer read.
    run(root.path(), &["care", "list", "--json"]);
    // Capture output, so child JSON does not interleave the test harness's report.
    let mut first = command(root.path());
    first
        .args([
            "care",
            "add",
            "--printer",
            "bench",
            "--name",
            "Nozzle",
            "--days",
            "30",
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = first.spawn().unwrap();
    let second: Output = command(root.path())
        .args([
            "care",
            "add",
            "--printer",
            "bench",
            "--name",
            "Belts",
            "--days",
            "30",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    assert!(second.status.success());
    assert_eq!(
        run(root.path(), &["care", "list", "--json"])["tasks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
