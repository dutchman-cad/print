//! `profiles` lists preset names from synthetic data folders and runs no slicer.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SECRET: &str = "profiles-test-secret-91c4";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A simulated config with one `[slicer]` of `kind` whose data folder is `dir/data folder`.
fn config(dir: &Path, kind: &str, printers: &str) -> PathBuf {
    let text = format!(
        "[backend]\nkind = \"simulated\"\n[slicer]\nkind = \"{kind}\"\npath = '{}'\ndatadir = '{}'\n{printers}",
        dir.join("absent-slicer").display(),
        dir.join("presets").display()
    );
    private(dir, &text)
}

fn private(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

fn printer(id: &str, names: [&str; 3]) -> String {
    format!(
        "[[printers]]\nid = \"{id}\"\nname = \"{id}\"\nmodel = \"demo\"\nprinter_profile = \"{}\"\nprint_profile = \"{}\"\nfilament_profile = \"{}\"\n",
        names[0], names[1], names[2]
    )
}

fn profiles(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .arg("profiles")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn orca_names_usage_missing_duplicates_and_no_settings() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    let preset = |name: &str, extra: &str| {
        format!("{{\"name\":\"{name}\",\"print_host\":\"{SECRET}\"{extra}}}")
    };
    write(
        &data.join("system/Vendor/machine/a.json"),
        &preset("Machine A", ""),
    );
    write(
        &data.join("system/Vendor/machine/base.json"),
        &preset("fdm_common", ",\"instantiation\":\"false\""),
    );
    write(
        &data.join("system/Vendor/process/p.json"),
        &preset("Twice", ""),
    );
    write(
        &data.join("user/default/process/p.json"),
        &preset("Twice", ""),
    );
    write(
        &data.join("user/default/filament/f.json"),
        &preset("PLA\\u001b", ""),
    );
    let config = config(
        dir.path(),
        "orcaslicer",
        &printer("bench", ["Machine A", "Twice", "Gone"]),
    );

    let output = profiles(&config, &["--json"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let report = json(&output);
    let slicer = &report["slicers"][0];
    assert_eq!(slicer["name"], "slicer");
    assert_eq!(slicer["system_presets_listed"], true);
    assert_eq!(
        slicer["presets"],
        serde_json::json!([
            {"kind": "printer", "name": "Machine A", "printers": ["bench"], "duplicate": false},
            {"kind": "print", "name": "Twice", "printers": ["bench"], "duplicate": true},
            {"kind": "filament", "name": "PLA", "printers": [], "duplicate": false},
        ])
    );
    assert_eq!(
        slicer["not_found"],
        serde_json::json!([{"kind": "filament", "name": "Gone", "printers": ["bench"]}])
    );
    assert!(!text(&output.stdout).contains(SECRET));

    let output = profiles(&config, &["--kind", "filament", "--slicer", "slicer"]);
    let listed = text(&output.stdout);
    assert!(
        listed.contains("  filament presets:\n    PLA\n"),
        "{listed}"
    );
    assert!(
        listed.contains(
            "  Configured but not found:\n    filament preset \"Gone\"  [used by bench]\n"
        ),
        "{listed}"
    );
    assert!(!listed.contains("Machine A"), "{listed}");
    assert!(!listed.contains(SECRET), "{listed}");
}

#[test]
fn prusa_lists_user_preset_file_names_without_reading_them() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    write(
        &data.join("printer/My MINI.ini"),
        &format!("key = {SECRET}"),
    );
    write(&data.join("print/broken.ini"), "[[[ not ini");
    write(&data.join("print/notes.txt"), "no preset");
    write(&data.join("filament/My PLA.ini"), "");
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer("bench", ["My MINI", "System print", "My PLA"]),
    );
    let output = profiles(&config, &[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let listed = text(&output.stdout);
    for expected in [
        "  PrusaSlicer system presets are not listed yet; these are user presets.\n",
        "  printer presets:\n    My MINI  [used by bench]\n",
        "  print presets:\n    broken\n",
        "  filament presets:\n    My PLA  [used by bench]\n",
        "  Configured, not a user preset (may be a system preset):\n    print preset \"System print\"  [used by bench]\n",
    ] {
        assert!(listed.contains(expected), "{expected}\n{listed}");
    }
    assert!(!listed.contains("notes"), "{listed}");
    assert!(!listed.contains(SECRET), "{listed}");
    assert!(!listed.contains("but not found"), "{listed}");
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_skipped() {
    use std::os::unix::fs::symlink;
    for kind in ["prusaslicer", "orcaslicer"] {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        write(&outside.join("machine/Linked.ini"), "");
        write(
            &outside.join("machine/Linked.json"),
            "{\"name\":\"Linked\"}",
        );
        let data = dir.path().join("presets");
        if kind == "prusaslicer" {
            std::fs::create_dir_all(data.join("print")).unwrap();
            symlink(outside.join("machine"), data.join("printer")).unwrap();
            symlink(
                outside.join("machine/Linked.ini"),
                data.join("print/Linked.ini"),
            )
            .unwrap();
        } else {
            std::fs::create_dir_all(data.join("user/machine")).unwrap();
            symlink(&outside, data.join("system")).unwrap();
            symlink(
                outside.join("machine/Linked.json"),
                data.join("user/machine/Linked.json"),
            )
            .unwrap();
        }
        let output = profiles(&config(dir.path(), kind, ""), &[]);
        assert!(output.status.success(), "{}", text(&output.stderr));
        let listed = text(&output.stdout);
        assert!(listed.contains("  No presets found.\n"), "{listed}");
        assert!(!listed.contains("Linked"), "{listed}");
    }
}

#[test]
fn broken_json_too_many_entries_and_a_missing_folder_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let orca = config(dir.path(), "orcaslicer", "");
    let output = profiles(&orca, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    let error = json(&output)["slicers"][0]["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        error,
        format!(
            "No OrcaSlicer data folder at {}. Set slicer.datadir to the slicer's data folder.",
            dir.path().join("presets").display()
        )
    );

    let broken = dir.path().join("presets/user/machine/bad.json");
    write(&broken, &format!("{{{SECRET}"));
    let output = profiles(&orca, &[]);
    assert_eq!(output.status.code(), Some(1));
    let listed = text(&output.stdout);
    assert!(
        listed.contains("Cannot read Orca preset JSON: "),
        "{listed}"
    );
    assert!(!listed.contains(SECRET), "{listed}");

    let folder = dir.path().join("presets/printer");
    std::fs::create_dir_all(&folder).unwrap();
    for index in 0..=20000 {
        std::fs::write(folder.join(format!("{index}.ini")), "").unwrap();
    }
    let output = profiles(&config(dir.path(), "prusaslicer", ""), &[]);
    assert_eq!(output.status.code(), Some(1));
    let listed = text(&output.stdout);
    assert!(
        listed.contains("Too many PrusaSlicer preset files in "),
        "{listed}"
    );
}

#[test]
fn cura_unknown_slicer_and_no_slicer() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("definition.json"), "{}");
    let cura = private(
        dir.path(),
        &format!(
            "[backend]\nkind = \"simulated\"\n[slicers.engine]\nkind = \"cura\"\ndefinition = '{}'\n",
            dir.path().join("definition.json").display()
        ),
    );
    let output = profiles(&cura, &[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "engine (cura)\n  Cura uses settings files, not preset names. Set slicer.definition and slicer.settings.\n"
    );

    let output = profiles(&cura, &["--slicer", "other"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr)
        .contains("No slicer named \"other\" is configured. Use one of: engine."));

    let none = private(dir.path(), "[backend]\nkind = \"simulated\"\n");
    let output = profiles(&none, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        json(&output)["error"],
        "No slicer is configured. Add [slicers.<name>] or [slicer] to the config."
    );
}
