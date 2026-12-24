//! `config-check` through the binary. Slicers are files that are never started, and the only
//! address is a local listener that must see no connection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]
use serde_json::Value;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Output;

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::*;

const SECRETS: &[&str] = &[
    "127.0.0.1",
    "SyntheticApiKey123",
    "SYNTHETICSERIAL01",
    "SyntheticCode99",
];

/// An executable file. Running it would leave a `started` file beside it.
fn slicer(root: &Path) -> PathBuf {
    let path = root.join("fake-slicer");
    std::fs::write(&path, "#!/bin/sh\ntouch \"$0.started\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

fn prusalink(port: u16, path: &Path) -> String {
    format!(
        "[backend]\nkind = \"printers\"\n\
         [slicers.prusa]\nkind = \"prusaslicer\"\npath = '{}'\n\
         [[printers]]\nid = \"mini\"\nname = \"Workbench\"\nmodel = \"Synthetic\"\n\
         kind = \"prusalink\"\nurl = \"http://127.0.0.1:{port}\"\napi_key = \"SyntheticApiKey123\"\n\
         printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n",
        path.display()
    )
}

fn bambu(slicer: &Path, ca_file: &Path) -> String {
    format!(
        "[slicers.orca]\nkind = \"orcaslicer\"\npath = '{}'\n\
         [[printers]]\nid = \"a1\"\nname = \"Shelf\"\nmodel = \"Synthetic\"\n\
         kind = \"bambu\"\nhost = \"127.0.0.1\"\nserial = \"SYNTHETICSERIAL01\"\n\
         access_code = \"SyntheticCode99\"\nca_file = '{}'\n\
         printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n",
        slicer.display(),
        ca_file.display()
    )
}

/// Runs both output forms, checks they agree and leak nothing, and returns the JSON one.
fn both(root: &Path, text: &str, code: i32) -> Value {
    let path = config(root, text);
    let human = run(root, &path, &["config-check"]);
    let json = run(root, &path, &["config-check", "--json"]);
    for out in [&human, &json] {
        assert_eq!(out.status.code(), Some(code), "{}", stderr(out));
        clean(out);
    }
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    let text = String::from_utf8(human.stdout).unwrap();
    let problems = report["problems"].as_array().unwrap();
    assert_eq!(report["ok"], code == 0, "{report}");
    assert_eq!(problems.is_empty(), code == 0, "{report}");
    assert_eq!(
        text.matches("\nProblem: ").count(),
        problems.len(),
        "{text}"
    );
    for problem in problems {
        assert!(text.contains(problem.as_str().unwrap()), "{text}");
    }
    report
}

fn clean(out: &Output) {
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(out));
    // A failure names the secret by its place in the list and prints neither it nor the output.
    let shown: Vec<usize> = (0..SECRETS.len())
        .filter(|&index| text.contains(SECRETS[index]))
        .collect();
    assert!(
        shown.is_empty(),
        "the output shows these entries of SECRETS: {shown:?}"
    );
}

fn problem(report: &Value, index: usize, part: &str) {
    let text = report["problems"][index].as_str().unwrap_or_default();
    assert!(text.contains(part), "{report}");
}

#[test]
fn good_config_contacts_and_starts_nothing() {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let program = slicer(root.path());
    let report = both(root.path(), &prusalink(port, &program), 0);
    assert_eq!(report["config"]["chosen_by"], "flag");
    #[cfg(unix)]
    assert_eq!(report["config"]["others_can_access"], false);
    assert_eq!(report["printers"][0]["id"], "mini");
    assert_eq!(report["printers"][0]["kind"], "prusalink");
    assert_eq!(report["printers"][0]["slicer"], "prusa");
    assert!(report["printers"][0]["can"]
        .as_array()
        .unwrap()
        .contains(&Value::from("start")));
    assert_eq!(report["slicers"][0]["needed"], true);
    assert_eq!(
        report["slicers"][0]["executable"],
        program.display().to_string()
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!root.path().join("fake-slicer.started").exists());
    assert!(!root.path().join("data").exists());
}

#[test]
fn good_ca_file_and_each_ca_file_problem() {
    let root = tempfile::tempdir().unwrap();
    let program = slicer(root.path());
    let ca = root.path().join("ca.pem");
    let text = format!("[backend]\nkind = \"printers\"\n{}", bambu(&program, &ca));

    let report = both(root.path(), &text, 1);
    problem(&report, 0, "Printer a1: Cannot find ca_file.");

    std::fs::write(&ca, "not a certificate").unwrap();
    let report = both(root.path(), &text, 1);
    problem(&report, 0, "Printer a1: Add a PEM CA certificate");

    let key = rcgen::generate_simple_self_signed(["synthetic".to_owned()]).unwrap();
    std::fs::write(&ca, key.cert.pem()).unwrap();
    let report = both(root.path(), &text, 0);
    // LAN control is off, so the printer can only be read and prepared for.
    assert_eq!(
        report["printers"][0]["can"],
        serde_json::json!(["monitor", "prepare"])
    );
}

#[test]
fn several_problems_are_all_listed() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    let both_printers = format!(
        "{}{}",
        prusalink(9, &missing),
        bambu(&missing, &root.path().join("absent.pem"))
    );
    let report = both(root.path(), &both_printers, 1);
    assert_eq!(report["problems"].as_array().unwrap().len(), 3, "{report}");
    problem(&report, 0, "Printer a1: Cannot find ca_file.");
    problem(&report, 1, "set slicers.orca.path");
    problem(&report, 2, "set slicers.prusa.path");
    assert_eq!(report["slicers"][0]["executable"], Value::Null);
}

#[test]
fn missing_slicer_and_data_folder() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    let report = both(root.path(), &prusalink(9, &missing), 1);
    assert_eq!(report["problems"].as_array().unwrap().len(), 1, "{report}");
    problem(&report, 0, "Cannot find prusaslicer.");
    assert_eq!(
        report["slicers"][0]["searched"],
        serde_json::json!([missing.display().to_string()])
    );

    let program = slicer(root.path());
    let text = prusalink(9, &program).replace(
        "[[printers]]",
        &format!("datadir = '{}'\n[[printers]]", missing.display()),
    );
    let report = both(root.path(), &text, 1);
    assert_eq!(report["problems"].as_array().unwrap().len(), 1, "{report}");
    problem(&report, 0, "slicers.prusa.datadir");
}

#[test]
fn unused_slicer_and_reused_secret_name() {
    let root = tempfile::tempdir().unwrap();
    let text = format!(
        "[backend]\nkind = \"simulated\"\n\
         [slicer]\nkind = \"prusaslicer\"\npath = '{}'\n\
         [[printers]]\nid = \"demo\"\nname = \"at 127.0.0.1\"\nmodel = \"Synthetic\"\n\
         host = \"127.0.0.1\"\n",
        root.path().join("missing").display()
    );
    let report = both(root.path(), &text, 0);
    assert_eq!(report["printers"][0]["name"], "[redacted]");
    assert_eq!(report["printers"][0]["slicer"], Value::Null);
    assert_eq!(report["slicers"][0]["needed"], false);
}

#[test]
fn loader_refusals_are_the_problem() {
    let root = tempfile::tempdir().unwrap();
    let report = both(root.path(), "[backend]\nkind = \"other\"\n", 1);
    problem(&report, 0, "Use simulated or printers.");
    let missing = root.path().join("absent.toml");
    let out = run(root.path(), &missing, &["config-check", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    problem(&report, 0, "Cannot open config");
    assert_eq!(report["config"]["others_can_access"], Value::Null);
}

#[cfg(unix)]
#[test]
fn readable_by_others_is_reported() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let path = config(root.path(), "[backend]\nkind = \"simulated\"\n");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = run(root.path(), &path, &["config-check", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["config"]["others_can_access"], true);
    problem(&report, 0, "chmod 600");
}

#[test]
fn environment_variable_is_named() {
    let root = tempfile::tempdir().unwrap();
    let path = config(root.path(), "[backend]\nkind = \"simulated\"\n");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(["config-check", "--json"])
        .env("DUTCHMAN_PRINT_CONFIG", &path)
        .output()
        .unwrap();
    let report = json(out);
    assert_eq!(report["config"]["chosen_by"], "environment");
}

#[cfg(target_os = "linux")]
#[test]
fn default_path_is_named() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("dutchman-print");
    std::fs::create_dir(&folder).unwrap();
    private(
        &folder.join("config.toml"),
        "[backend]\nkind = \"simulated\"\n",
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("config-check")
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("XDG_CONFIG_HOME", root.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("(the default path)"));
}
