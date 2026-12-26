//! `init` with CuraEngine: definition and settings files instead of preset names. The slicer
//! is a file that is never started, and nothing is contacted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use dutchman_print::config::Config;

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::{cli, config, stderr};

const URL: &[&str] = &["--url", "http://127.0.0.1:1"];
const STEP: &str = "Add the comment line ; nozzle_diameter = 0.4, with the size in machine_nozzle_size, to machine_start_gcode in the Cura files.";
const CURA_KINDS: [&str; 6] = [
    "octoprint",
    "moonraker",
    "snapmaker-u1",
    "duet",
    "duet-sbc",
    "repetier",
];
const REAL: &str = "[backend]\nkind = \"printers\"\n";

fn moonraker(id: &str, extra: &str) -> String {
    format!("[[printers]]\nkind = \"moonraker\"\nid = \"{id}\"\nname = \"{id}\"\nmodel = \"m\"\nurl = \"http://127.0.0.1:1\"\n{extra}")
}

const PRESETS: &str = "printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n";

/// Runs `init` without a terminal inside `dir`, so relative paths start there.
fn init(dir: &Path, args: &[&str]) -> Output {
    let home = dir.join("home");
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("init")
        .args(args)
        .current_dir(dir)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A folder with a definition and settings files whose names are not in sorted order.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["machine.def.json", "z.json", "a.json", "m.json"] {
        std::fs::write(dir.path().join(name), "{}").unwrap();
    }
    dir
}

fn kind_args(kind: &str) -> Vec<&str> {
    let mut args = vec!["--kind", kind];
    match kind {
        "octoprint" => args.extend(["--api-key", "SyntheticApiKey123"]),
        "duet" | "duet-sbc" => args.extend(["--nozzle-diameter", "0.4"]),
        "repetier" => args.extend([
            "--api-key",
            "SyntheticApiKey123",
            "--slug",
            "demo",
            "--nozzle-diameter",
            "0.4",
        ]),
        _ => {}
    }
    args
}

fn same_file(path: &Path, dir: &Path, name: &str) {
    assert!(path.is_absolute(), "{}", path.display());
    assert_eq!(
        path.canonicalize().unwrap(),
        dir.join(name).canonicalize().unwrap()
    );
}

/// `config-check` with a CuraEngine on PATH that must never start.
fn assert_config_check(dir: &Path, path: &Path) {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let engine = bin.join(if cfg!(windows) {
        "CuraEngine.exe"
    } else {
        "CuraEngine"
    });
    std::fs::write(&engine, "#!/bin/sh\ntouch \"$0.started\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let out = cli(dir, path)
        .arg("config-check")
        .env("PATH", &bin)
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{shown}{}", stderr(&out));
    assert!(shown.contains("CuraEngine"), "{shown}");
    assert!(!bin.join("CuraEngine.started").exists());
}

#[test]
fn every_kind_that_can_use_cura_gets_a_config_that_loads_and_passes_config_check() {
    for kind in CURA_KINDS {
        let dir = folder();
        let path = dir.path().join("config.toml");
        let mut args = vec!["--output", "config.toml", "--slicer", "cura"];
        args.extend(kind_args(kind));
        args.extend(URL);
        args.extend(["--definition", "machine.def.json"]);
        args.extend(["--settings", "z.json", "--settings", "a.json"]);
        args.extend(["--settings", "m.json"]);
        let out = init(dir.path(), &args);
        assert!(out.status.success(), "{kind}: {}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains(STEP));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains(STEP), "{written}");
        assert!(!written.contains("_profile"), "{written}");
        let config = Config::load(&path).unwrap();
        let slicer = config.slicer.as_ref().unwrap();
        assert_eq!(slicer.kind, "cura");
        same_file(
            slicer.definition.as_ref().unwrap(),
            dir.path(),
            "machine.def.json",
        );
        assert_eq!(slicer.settings.len(), 3);
        for (path, name) in slicer.settings.iter().zip(["z.json", "a.json", "m.json"]) {
            same_file(path, dir.path(), name);
        }
        assert_config_check(dir.path(), &path);
    }
}

#[test]
fn cura_without_settings_files_loads() {
    let dir = folder();
    let mut args = vec!["--output", "config.toml", "--slicer", "cura"];
    args.extend(["--kind", "moonraker", "--definition", "machine.def.json"]);
    args.extend(URL);
    let out = init(dir.path(), &args);
    assert!(out.status.success(), "{}", stderr(&out));
    let config = Config::load(&dir.path().join("config.toml")).unwrap();
    assert!(config.slicer.unwrap().settings.is_empty());
}

#[test]
fn wrong_cura_answers_are_refused_before_writing() {
    let bambu = ["--host", "127.0.0.1", "--serial", "S", "--access-code", "C"];
    let cura = ["--slicer", "cura", "--definition", "machine.def.json"];
    let prusalink = [
        &["--kind", "prusalink", "--api-key", "SyntheticApiKey123"][..],
        URL,
    ]
    .concat();
    let klipper = [&["--kind", "moonraker"][..], URL].concat();
    let many: Vec<&str> = ["--settings", "a.json"].repeat(33);
    let cases: Vec<(Vec<&str>, &str)> = vec![
        ([&prusalink[..], &cura].concat(), "need prusaslicer"),
        (
            [&["--kind", "bambu"][..], &bambu[..], &cura].concat(),
            "need orcaslicer",
        ),
        (
            [&prusalink[..], &["--definition", "machine.def.json"]].concat(),
            "--definition does not apply to prusalink",
        ),
        (
            [&["--kind", "simulated"][..], &cura[..]].concat(),
            "init sets up no slicer",
        ),
        (
            [
                &["--kind", "snapmaker-2", "--host", "127.0.0.1"][..],
                &cura[..],
            ]
            .concat(),
            "init sets up no slicer",
        ),
        (
            [&klipper[..], &["--slicer", "cura"]].concat(),
            "Missing --definition",
        ),
        (
            [
                &klipper[..],
                &["--slicer", "cura", "--definition", "gone.json"],
            ]
            .concat(),
            "--definition: Cannot use gone.json",
        ),
        (
            [&klipper[..], &cura, &["--settings", "gone.json"]].concat(),
            "--settings: Cannot use gone.json",
        ),
        (
            [&klipper[..], &cura, &many].concat(),
            "at most 32 Cura settings files",
        ),
        (
            [&klipper[..], &cura, &["--printer-profile", "P"]].concat(),
            "Leave out --printer-profile",
        ),
        (
            [&klipper[..], &cura, &["--print-profile", "P"]].concat(),
            "Leave out --print-profile",
        ),
        (
            [&klipper[..], &cura, &["--filament-profile", "P"]].concat(),
            "Leave out --filament-profile",
        ),
        (
            [&klipper[..], &["--definition", "machine.def.json"]].concat(),
            "Add --slicer cura",
        ),
        (
            [
                &klipper[..],
                &["--slicer", "orcaslicer", "--settings", "a.json"],
            ]
            .concat(),
            "--settings is for CuraEngine only",
        ),
    ];
    for (args, expected) in cases {
        let dir = folder();
        let out = init(
            dir.path(),
            &[&["--output", "config.toml"][..], &args[..]].concat(),
        );
        let error = stderr(&out);
        assert!(!out.status.success(), "{expected}");
        assert!(error.contains(expected), "{expected}: {error}");
        assert!(!dir.path().join("config.toml").exists(), "{expected}");
    }
}

/// `init --add` of a Klipper printer, which any slicer suits.
fn add(dir: &Path, path: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--add", "--output", path.to_str().unwrap()];
    all.extend(["--kind", "moonraker"]);
    if !args.contains(&"--name") {
        all.extend(["--name", "New"]);
    }
    all.extend(URL);
    all.extend_from_slice(args);
    init(dir, &all)
}

const NEW_CURA: &[&str] = &[
    "--slicer",
    "cura",
    "--definition",
    "machine.def.json",
    "--settings",
    "z.json",
];

/// The table each printer resolves to, in file order.
fn tables(config: &Config) -> Vec<Option<String>> {
    config
        .printers
        .iter()
        .map(|printer| {
            let chosen = config.slicer_for(printer).unwrap();
            let mut tables = config.slicers.iter();
            tables
                .find(|(_, t)| std::ptr::eq(*t, chosen))
                .map(|(name, _)| name.clone())
        })
        .collect()
}

#[test]
fn add_writes_a_cura_table_when_the_file_has_none_or_only_others() {
    let named = |rest: &str| {
        format!("{REAL}[slicers.main]\nkind = \"prusaslicer\"\n{rest}# the end, no newline")
    };
    let first = format!("slicer = \"main\"\n{PRESETS}");
    let several = format!(
        "[slicers.cura]\nkind = \"orcaslicer\"\n{}{}",
        moonraker("first", &first),
        moonraker("second", &format!("slicer = \"cura\"\n{PRESETS}"))
    );
    for (before, expected) in [
        (REAL.to_owned(), vec!["cura"]),
        (named(&moonraker("first", &first)), vec!["main", "cura"]),
        // The usual table name belongs to another slicer here.
        (named(&several), vec!["main", "cura", "cura-2"]),
    ] {
        let dir = folder();
        let path = config(dir.path(), &before);
        let out = add(dir.path(), &path, NEW_CURA);
        assert!(out.status.success(), "{}", stderr(&out));
        let shown = String::from_utf8_lossy(&out.stdout).into_owned();
        let name = *expected.last().unwrap();
        assert!(shown.contains(&format!("[slicers.{name}]")), "{shown}");
        assert!(shown.contains(STEP), "{shown}");
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(&before), "{after}");
        let loaded = Config::load(&path).unwrap();
        let names: Vec<_> = tables(&loaded).into_iter().flatten().collect();
        assert_eq!(names, expected);
        assert_eq!(
            loaded.printers.last().unwrap().slicer.as_deref(),
            Some(name)
        );
        if before == REAL {
            assert_config_check(dir.path(), &path);
        }
    }
}

#[test]
fn add_reuses_a_cura_table_and_adds_one_only_for_other_files() {
    let dir = folder();
    let path = dir.path().join("config.toml");
    config(dir.path(), REAL);
    assert!(add(dir.path(), &path, NEW_CURA).status.success());
    // A wrapper the user set after init; a new table must start the same program.
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.replace("# path = \"/path/to/CuraEngine\"", "path = \"my-engine\"");
    config(dir.path(), &text);
    let steps: [(&[&str], &str); 3] = [
        // Without files, the one table; the same files, found again; other files.
        (&["--name", "Second"], "cura"),
        (&["--name", "Third"], "cura"),
        (&["--name", "Fourth"], "cura-2"),
    ];
    for (i, (name, table)) in steps.into_iter().enumerate() {
        let mut args = vec!["--add", "--output", path.to_str().unwrap()];
        args.extend(["--kind", "moonraker"]);
        args.extend(URL);
        args.extend(name);
        match i {
            0 => {}
            1 => args.extend(NEW_CURA),
            _ => {
                args.extend(NEW_CURA);
                args.extend(["--settings", "a.json"]);
            }
        }
        let out = init(dir.path(), &args);
        assert!(out.status.success(), "{}", stderr(&out));
        let loaded = Config::load(&path).unwrap();
        assert_eq!(tables(&loaded).pop().unwrap().as_deref(), Some(table));
    }
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.slicers.len(), 2);
    assert_eq!(loaded.slicers["cura-2"].settings.len(), 2);
    let engine = Some(PathBuf::from("my-engine"));
    assert_eq!(loaded.slicers["cura-2"].path, engine);

    // Two tables now: without files or a terminal, init cannot tell which one is meant.
    let before = std::fs::read_to_string(&path).unwrap();
    let out = add(dir.path(), &path, &["--name", "Fifth"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--definition"), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn add_shares_a_single_cura_table_and_keeps_the_shorthand() {
    let dir = folder();
    let path = dir.path().join("config.toml");
    let mut args = vec!["--output", "config.toml", "--kind", "moonraker"];
    args.extend(URL);
    args.extend(NEW_CURA);
    assert!(init(dir.path(), &args).status.success());
    let before = std::fs::read_to_string(&path).unwrap();
    let out = add(dir.path(), &path, NEW_CURA);
    assert!(out.status.success(), "{}", stderr(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&before));
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.printers.len(), 2);
    assert_eq!(loaded.printers[1].slicer, None);

    // Other files would need a second table beside [slicer], which no config may have.
    let out = add(
        dir.path(),
        &path,
        &[
            "--name",
            "Other",
            "--slicer",
            "cura",
            "--definition",
            "a.json",
        ],
    );
    assert!(!out.status.success());
    let error = stderr(&out);
    assert!(error.contains("needs its own Cura files"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
}

#[test]
fn add_refuses_when_other_printers_would_lose_their_slicer() {
    let shorthand = format!(
        "{REAL}[slicer]\nkind = \"prusaslicer\"\n{}",
        moonraker("first", PRESETS)
    );
    let unnamed = format!(
        "{REAL}[slicers.main]\nkind = \"prusaslicer\"\n{}",
        moonraker("first", PRESETS)
    );
    let inline = format!(
        "slicers = {{ main = {{ kind = \"prusaslicer\" }} }}\n{REAL}{}",
        moonraker("first", &format!("slicer = \"main\"\n{PRESETS}"))
    );
    for (before, expected) in [
        (shorthand, "Rename [slicer] to [slicers.prusaslicer]"),
        (
            unnamed,
            "without naming it: first. Add slicer = \"main\" to each",
        ),
        (inline, "own [slicers.<name>] table"),
    ] {
        let dir = folder();
        let path = config(dir.path(), &before);
        let out = add(dir.path(), &path, NEW_CURA);
        assert!(!out.status.success(), "{expected}");
        let error = stderr(&out);
        assert!(error.contains(expected), "{expected}: {error}");
        assert!(error.contains("Nothing was written."), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}

#[test]
fn add_gives_a_bambu_printer_the_orca_table_a_file_with_slicers_lacks() {
    // PrusaLink takes PrusaSlicer only, so it keeps its table without naming it.
    let before = format!(
        "{REAL}[slicers.main]\nkind = \"prusaslicer\"\n[[printers]]\nkind = \"prusalink\"\nid = \"mini\"\nname = \"Mini\"\nmodel = \"m\"\nurl = \"http://127.0.0.1:1\"\napi_key = \"SyntheticApiKey123\"\n{PRESETS}"
    );
    let dir = folder();
    let path = config(dir.path(), &before);
    let fingerprint = "0123456789abcdef".repeat(4);
    let mut args = vec!["--add", "--output", path.to_str().unwrap()];
    args.extend(["--kind", "bambu", "--host", "127.0.0.1", "--serial"]);
    args.extend(["SYNTHETICSERIAL01", "--access-code", "SyntheticCode99"]);
    args.extend(["--cert-sha256", &fingerprint]);
    let out = init(dir.path(), &args);
    assert!(out.status.success(), "{}", stderr(&out));
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with(&before));
    let names: Vec<_> = tables(&Config::load(&path).unwrap())
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(names, ["main", "orcaslicer"]);
}

#[test]
fn the_guide_names_the_nozzle_step_in_the_same_words() {
    let guide = include_str!("../../../docs/print.md").replace('`', "");
    let words = guide.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(words.contains(STEP));
}
