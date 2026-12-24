//! `init --add` on a file without any slicer: the new `[slicer]` table is the one plain `init`
//! writes, and it is only added when nothing else in the file changes. Nothing is contacted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use dutchman_print::config::Config;

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::{cli, config, stderr};

const REAL: &str = "[backend]\nkind = \"printers\"\n";
const SECRET: &str = "SyntheticCode99";
const KLIPPER: &[&str] = &["--kind", "moonraker", "--url", "http://127.0.0.1:1"];
const PRUSALINK: &[&str] = &[
    "--kind",
    "prusalink",
    "--url",
    "http://127.0.0.1:1",
    "--api-key",
    SECRET,
];
const BAMBU: &[&str] = &[
    "--kind",
    "bambu",
    "--host",
    "127.0.0.1",
    "--serial",
    "SYNTHETICSERIAL01",
    "--access-code",
    SECRET,
    "--cert-sha256",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];

fn init(dir: &Path, args: &[&str]) -> Output {
    let home = dir.join("home");
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("init")
        .args(args)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn add(dir: &Path, path: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--add", "--output", path.to_str().unwrap()];
    all.extend_from_slice(args);
    init(dir, &all)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A printer Print only monitors, with `extra` lines.
fn watched(extra: &str) -> String {
    format!("[[printers]]\nkind = \"elegoo-sdcp\"\nid = \"resin\"\nname = \"Resin\"\nmodel = \"m\"\nprofile = \"resin\"\nhost = \"127.0.0.1\"\n{extra}")
}

/// The `[slicer]` table with its comments, up to the first printer.
fn slicer_section(text: &str) -> &str {
    let start = text.find("# The slicer that prepares jobs.").unwrap();
    let section = &text[start..];
    &section[..section.find("[[printers]]").unwrap()]
}

#[test]
fn a_file_without_a_slicer_gets_the_table_plain_init_writes() {
    let orca = [KLIPPER, &["--slicer", "orcaslicer"]].concat();
    for (args, kind, title) in [
        (KLIPPER, "prusaslicer", "PrusaSlicer"),
        (PRUSALINK, "prusaslicer", "PrusaSlicer"),
        (orca.as_slice(), "orcaslicer", "OrcaSlicer"),
        (BAMBU, "orcaslicer", "OrcaSlicer"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = config(dir.path(), REAL);
        let out = add(dir.path(), &path, args);
        assert!(out.status.success(), "{}", stderr(&out));
        let shown = stdout(&out);
        let line = format!("Also added [slicer] for {title}, which only this printer uses.");
        assert!(shown.contains(&line), "{shown}");
        assert!(!shown.contains(SECRET), "{shown}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(REAL), "{after}");
        let loaded = Config::load(&path).unwrap();
        assert!(loaded.slicers.is_empty());
        assert_eq!(loaded.printers[0].slicer, None);
        assert_eq!(loaded.slicer_for(&loaded.printers[0]).unwrap().kind, kind);

        let plain = dir.path().join("plain.toml");
        let mut all = vec!["--output", plain.to_str().unwrap()];
        all.extend_from_slice(args);
        assert!(init(dir.path(), &all).status.success());
        let plain = std::fs::read_to_string(&plain).unwrap();
        assert_eq!(slicer_section(&after), slicer_section(&plain));
    }
}

#[test]
fn a_second_printer_shares_the_added_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = config(dir.path(), REAL);
    assert!(add(dir.path(), &path, KLIPPER).status.success());
    let out = add(dir.path(), &path, KLIPPER);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("Also added"), "{}", stdout(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after.matches("\n[slicer]\n").count(), 1);
    assert_eq!(Config::load(&path).unwrap().printers.len(), 2);
}

#[test]
fn monitoring_only_printers_stay_without_a_slicer() {
    let dir = tempfile::tempdir().unwrap();
    let before = format!("# watch only\n{REAL}{}", watched(""));
    let path = config(dir.path(), &before);
    let out = add(dir.path(), &path, KLIPPER);
    assert!(out.status.success(), "{}", stderr(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&before), "{after}");
    assert_slicers(dir.path(), &path);

    // Such a printer takes no `slicer` line at all, so the file does not load.
    let before = format!("{REAL}{}", watched("slicer = \"none\"\n"));
    let path = config(dir.path(), &before);
    let out = add(dir.path(), &path, KLIPPER);
    assert!(!out.status.success());
    let error = stderr(&out);
    assert!(
        error.contains("leave slicer and slicer profiles unset"),
        "{error}"
    );
    assert!(error.contains("Nothing was written."), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// The first printer has no slicer, and the added one has the new table.
fn assert_slicers(dir: &Path, path: &Path) {
    let out = cli(dir, path)
        .args(["config-check", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["printers"][0]["slicer"].is_null(), "{report}");
    assert_eq!(report["printers"][1]["slicer"], "slicer", "{report}");
}

/// A Klipper printer with preset names and this `slicer` line.
fn slicing(slicer: &str) -> String {
    format!(
        "{REAL}[[printers]]\nkind = \"moonraker\"\nid = \"first\"\nname = \"First\"\nmodel = \"m\"\nurl = \"http://127.0.0.1:1\"\nslicer = \"{slicer}\"\nprinter_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n"
    )
}

#[test]
fn a_printer_for_sliced_files_keeps_no_slicer_when_one_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let before = slicing("none");
    let path = config(dir.path(), &before);
    let out = add(dir.path(), &path, KLIPPER);
    assert!(out.status.success(), "{}", stderr(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&before), "{after}");
    assert_slicers(dir.path(), &path);
}

#[test]
fn a_slicing_printer_with_an_unknown_slicer_name_is_refused_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let before = slicing("missing");
    let path = config(dir.path(), &before);
    let out = add(dir.path(), &path, KLIPPER);
    assert!(!out.status.success());
    let error = stderr(&out);
    assert!(
        error.contains("Printer first names an unknown slicer"),
        "{error}"
    );
    assert!(error.contains("Nothing was written."), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn a_simulated_file_never_gets_a_slicer() {
    let dir = tempfile::tempdir().unwrap();
    let before = format!("[backend]\nkind = \"simulated\"\n{}", cli_helpers::PRINTER);
    let path = config(dir.path(), &before);
    // A real printer cannot join a simulated backend, so no table is written for it either.
    let out = add(dir.path(), &path, KLIPPER);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("simulated backend"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let out = add(dir.path(), &path, &["--kind", "simulated"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("Also added"), "{}", stdout(&out));
    let loaded = Config::load(&path).unwrap();
    assert!(loaded.slicer.is_none() && loaded.slicers.is_empty());
}

#[test]
fn comments_line_endings_and_mode_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let before = format!(
        "# my farm\n[backend]  # real\nkind = \"printers\"\n\n\n{}# last words",
        watched("")
    )
    .replace('\n', "\r\n");
    let path = config(dir.path(), &before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    }
    let out = add(dir.path(), &path, KLIPPER);
    assert!(out.status.success(), "{}", stderr(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&before), "{after}");
    assert!(after.contains("\r\n[slicer]\r\nkind = \"prusaslicer\"\r\n"));
    assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
    assert_eq!(Config::load(&path).unwrap().printers.len(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o400);
    }
}

#[test]
fn nothing_is_written_when_a_later_answer_is_wrong() {
    // The slicer is settled before these are refused.
    let wrong_preset = [KLIPPER, &["--print-profile=-bad"]].concat();
    let inline = "printers = []\n[backend]\nkind = \"printers\"\n";
    for (before, args, expected) in [
        (REAL, wrong_preset.as_slice(), "hyphen"),
        (inline, KLIPPER, "printers = [...]"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = config(dir.path(), before);
        let out = add(dir.path(), &path, args);
        assert!(!out.status.success(), "{expected}");
        assert!(stderr(&out).contains(expected), "{}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
