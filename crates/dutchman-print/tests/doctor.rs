//! Synthetic CLI fixtures only; no installed slicer, real printer or external host.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::*;
use serde_json::Value;
use std::path::Path;

fn data(root: &Path) {
    std::fs::create_dir(root.join("data")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(root.join("data"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
}

#[test]
fn complete_json_on_bad_config_and_usage_errors_keep_exit_codes() {
    let root = tempfile::tempdir().unwrap();
    let path = config(root.path(), "secret-invalid = 'never-echo-this'\n");
    data(root.path());
    let out = run(
        root.path(),
        &path,
        &["doctor", "--json", "--listen", "127.0.0.1:0"],
    );
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["schema"], 1);
    assert_eq!(report["ok"], false);
    assert_eq!(report["checks"][0]["name"], "config-file");
    assert!(report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "computer.version"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("never-echo-this"));
    assert_eq!(
        run(root.path(), &path, &["doctor", "--bad-flag"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn report_export_is_private_and_refuses_replacement_even_when_checks_fail() {
    let root = tempfile::tempdir().unwrap();
    let path = config(root.path(), "bad = 'synthetic-key'\n");
    data(root.path());
    let report = root.path().join("doctor.txt");
    let args = [
        "doctor",
        "--report",
        report.to_str().unwrap(),
        "--json",
        "--listen",
        "127.0.0.1:0",
    ];
    let first = run(root.path(), &path, &args);
    assert_eq!(first.status.code(), Some(1));
    let text = std::fs::read_to_string(&report).unwrap();
    assert!(text.starts_with("Dutchman Print doctor"));
    assert!(!text.contains("synthetic-key"));
    assert_eq!(run(root.path(), &path, &args).status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&report).unwrap(), text);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&report).unwrap().permissions().mode() & 0o077,
            0
        );
    }
}

#[cfg(unix)]
#[test]
fn cube_only_runs_with_slice_and_never_becomes_a_job() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    data(root.path());
    let program = root.path().join("fake-cura");
    let started = root.path().join("slice-started");
    // Only the public CLI is imitated; the output is invented non-printable test data.
    private(&program, &format!("#!/bin/sh\nif [ \"$1\" = help ]; then echo 'CuraEngine synthetic version'; exit 0; fi\nprintf slice > '{}'\nwhile [ \"$#\" -gt 0 ]; do\n if [ \"$1\" = -o ]; then shift; printf ';TIME:1\\nG1 X1 Y1 E1\\n' > \"$1\"; fi\n shift\ndone\n", started.display()));
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let definition = root.path().join("definition.json");
    private(&definition, "{\"name\":\"Synthetic\",\"settings\":{}}");
    let path = config(root.path(), &format!("[backend]\nkind='simulated'\nslice=true\n[slicer]\nkind='cura'\npath='{}'\ndefinition='{}'\n{PRINTER}", program.display(), definition.display()));
    let out = run(
        root.path(),
        &path,
        &["doctor", "--json", "--listen", "127.0.0.1:0"],
    );
    let _: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!started.exists());
    let out = run(
        root.path(),
        &path,
        &["doctor", "--slice", "--json", "--listen", "127.0.0.1:0"],
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(started.exists());
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "printer-1.cube" && c["result"] == "fine"),
        "{report}"
    );
    assert!(std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .next()
        .is_none());
}
