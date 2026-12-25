//! `init --slicer none`: a printer that needs no slicer on this computer. Nothing is contacted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use dutchman_print::config::Config;

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::{cli, config, stderr};

const KLIPPER: &[&str] = &["--kind", "moonraker", "--url", "http://127.0.0.1:1"];
const PRUSALINK: &[&str] = &[
    "--kind",
    "prusalink",
    "--url",
    "http://127.0.0.1:1",
    "--api-key",
    "SyntheticKey99",
];
const BAMBU: &[&str] = &[
    "--kind",
    "bambu",
    "--host",
    "127.0.0.1",
    "--serial",
    "SYNTHETICSERIAL01",
    "--access-code",
    "SyntheticCode99",
    "--cert-sha256",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];
const NONE: &[&str] = &["--slicer", "none"];
const HINT: &str = "An already sliced file is only accepted if it names this printer's model.";

/// `program`, then `args`, with every config folder inside `dir`.
fn run(program: &mut Command, dir: &Path, path: &Path, args: &[&str]) -> Output {
    let home = dir.join("home");
    program
        .args(["init", "--output", path.to_str().unwrap()])
        .args(args)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn init(dir: &Path, path: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    run(&mut command, dir, path, args)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_written_file_passes_both_config_checks_and_the_end_says_how_to_add_a_file() {
    for (args, file, binary) in [
        (PRUSALINK, "part.gcode", true),
        (KLIPPER, "part.gcode", false),
        (BAMBU, "part.gcode.3mf", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let out = init(
            dir.path(),
            &path,
            &[args, NONE, &["--id", "bench"]].concat(),
        );
        assert!(out.status.success(), "{}", stderr(&out));
        let shown = stdout(&out);
        let add = format!("dutchman-print queue add {file} --printer bench\n");
        assert!(shown.contains("Next, start the print queue and leave it running:\n"));
        assert!(shown.contains("To add one, open a second terminal:\n"));
        assert!(shown.contains(&add), "{shown}");
        assert_eq!(shown.contains(".bgcode"), binary, "{shown}");
        // The model is still the placeholder.
        assert!(shown.contains(HINT), "{shown}");
        assert!(shown.contains("sliced_for = [\"NAME\"]"), "{shown}");
        for wrong in ["Synthetic", "preset", "Also added", "SolidCraft"] {
            assert!(!shown.contains(wrong), "{wrong}: {shown}");
        }

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nslicer = \"none\"\n"), "{text}");
        assert!(!text.contains("[slicer"), "{text}");
        assert!(!text.contains("_profile"), "{text}");
        for extra in [&[][..], &["--slicer"]] {
            let out = cli(dir.path(), &path)
                .args(["config-check", "--json"])
                .args(extra)
                .output()
                .unwrap();
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(out.status.success(), "{report}");
            assert_eq!(report["ok"], true, "{report}");
            assert!(report["printers"][0]["slicer"].is_null(), "{report}");
            if !extra.is_empty() {
                assert_eq!(report["slicer_checks"][0]["result"], "not_needed");
            }
        }
    }
}

#[test]
fn a_named_model_needs_no_line_about_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let args = [KLIPPER, NONE, &["--model", "Bench machine"]].concat();
    let out = init(dir.path(), &path, &args);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains(HINT), "{}", stdout(&out));
}

#[test]
fn adding_one_changes_no_other_printers_slicer() {
    let orca = [KLIPPER, &["--slicer", "orcaslicer", "--id", "first"]].concat();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert!(init(dir.path(), &path, &orca).status.success());
    let shorthand = std::fs::read_to_string(&path).unwrap();
    let named = shorthand.replace("\n[slicer]\n", "\n[slicers.mine]\n");
    assert_ne!(shorthand, named);
    for before in [shorthand, named] {
        let path = config(dir.path(), &before);
        let args = [&["--add"][..], PRUSALINK, NONE, &["--id", "second"]].concat();
        let out = init(dir.path(), &path, &args);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(!stdout(&out).contains("Also added"), "{}", stdout(&out));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(&before), "{after}");
        let loaded = Config::load(&path).unwrap();
        let first = &loaded.printers[0];
        assert_eq!(loaded.slicer_for(first).unwrap().kind, "orcaslicer");
        assert_eq!(loaded.printers[1].slicer.as_deref(), Some("none"));
        assert_eq!(
            loaded.slicers.len() + usize::from(loaded.slicer.is_some()),
            1
        );
    }
}

#[test]
fn a_slicing_printer_can_join_one_without_a_slicer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert!(init(dir.path(), &path, &[KLIPPER, NONE].concat())
        .status
        .success());
    let out = init(dir.path(), &path, &[&["--add"][..], PRUSALINK].concat());
    assert!(out.status.success(), "{}", stderr(&out));
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.printers[0].slicer.as_deref(), Some("none"));
    let second = &loaded.printers[1];
    assert_eq!(loaded.slicer_for(second).unwrap().kind, "prusaslicer");
}

#[test]
fn flags_that_contradict_it_are_refused_before_writing() {
    let watched = &["--kind", "snapmaker-2", "--host", "127.0.0.1"][..];
    for (args, message) in [
        (
            [KLIPPER, NONE, &["--printer-profile", "P"]].concat(),
            "--printer-profile names a slicer preset, but with --slicer none",
        ),
        (
            [PRUSALINK, NONE, &["--print-profile", "Q"]].concat(),
            "--print-profile names a slicer preset, but with --slicer none",
        ),
        (
            [BAMBU, NONE, &["--filament-profile", "F"]].concat(),
            "--filament-profile names a slicer preset, but with --slicer none",
        ),
        (
            [KLIPPER, NONE, &["--definition", "d.json"]].concat(),
            "--definition is for CuraEngine only, but with --slicer none",
        ),
        (
            [KLIPPER, NONE, &["--settings", "s.json"]].concat(),
            "--settings is for CuraEngine only, but with --slicer none",
        ),
        (
            [watched, NONE].concat(),
            "--slicer does not apply to snapmaker-2 printers",
        ),
        (
            [&["--kind", "simulated"][..], NONE].concat(),
            "--slicer does not apply to simulated printers",
        ),
        (
            [PRUSALINK, &["--slicer", "orcaslicer"]].concat(),
            "or to none if you only add files that are already sliced",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let out = init(dir.path(), &dir.path().join("config.toml"), &args);
        assert!(!out.status.success(), "{message}");
        assert!(stderr(&out).contains(message), "{}", stderr(&out));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

/// The real program on a private terminal, for a kind that only one slicer works for.
#[cfg(unix)]
#[test]
fn a_terminal_offers_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // An empty answer keeps the slicer, and then the preset names are asked.
    for (answer, none) in [("none", true), ("2", true), ("", false)] {
        let mut steps = vec![
            ("Storage path name", ""),
            ("Installed nozzle diameter", ""),
            ("Slicer (number or name, Enter for 1): ", answer),
        ];
        if !none {
            steps.extend([("Printer preset", ""), ("Print preset", "")]);
            steps.push(("Filament preset", ""));
        }
        let mut command = Command::new("python3");
        command
            .args(["-I", "-c", include_str!("helpers/init_terminal.py")])
            .arg(serde_json::to_string(&steps).unwrap())
            .arg(env!("CARGO_BIN_EXE_dutchman-print"));
        let args = [
            PRUSALINK,
            &["--name", "MINI", "--id", "mini", "--model", "M", "--force"],
        ]
        .concat();
        let out = run(&mut command, dir.path(), &path, &args);
        let shown = stdout(&out);
        assert!(out.status.success(), "{shown}\n{}", stderr(&out));
        assert!(shown.contains("I only add files that are already sliced"));
        assert_eq!(
            shown.contains("queue add part.gcode --printer mini"),
            none,
            "{shown}"
        );
        assert_eq!(shown.contains("preset"), !none, "{shown}");
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.printers[0].slicer.as_deref() == Some("none"), none);
        assert_eq!(loaded.slicer.is_none(), none);
    }
}
