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
            {"kind": "printer", "name": "Machine A", "printers": ["bench"], "duplicate": false,
                "own": false, "built_in": true},
            {"kind": "print", "name": "Twice", "printers": ["bench"], "duplicate": true,
                "own": true, "built_in": true},
            {"kind": "filament", "name": "PLA", "printers": [], "duplicate": false,
                "own": true, "built_in": false},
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
        listed.contains("  filament presets:\n    PLA  (own)\n"),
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
        "  Built-in printer and print presets are listed whether or not they are enabled in PrusaSlicer.\n",
        "  No built-in presets listed from ",
        "  printer presets:\n    My MINI  (own)  [used by bench]\n",
        "  print presets:\n    broken  (own)\n",
        "  filament presets:\n    My PLA  (own)  [used by bench]\n",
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

/// The `presets`, `not_found` and `notices` of the only slicer of a successful listing.
fn prusa_report(config: &Path) -> serde_json::Value {
    let output = profiles(config, &["--json"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(!text(&output.stdout).contains(SECRET));
    json(&output)["slicers"][0].clone()
}

fn names<'a>(slicer: &'a serde_json::Value, kind: &str) -> Vec<&'a str> {
    slicer["presets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|preset| preset["kind"] == kind)
        .map(|preset| preset["name"].as_str().unwrap())
        .collect()
}

fn preset<'a>(slicer: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    slicer["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|preset| preset["name"] == name)
        .unwrap()
}

#[test]
fn prusa_lists_bundle_names_without_templates_and_marks_enabled_filaments() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    let long = "x".repeat(1 << 20);
    write(
        &data.join("vendor/Acme.ini"),
        &format!(
            "\u{feff}[printer:Acme One]\r\nprint_host = {SECRET}\r\n[printer:*common*]\n\
             [printer_model:ONE]\n[print:*base*]\n[print:0.2 mm @ONE]\nstart = {long}\n\
             [print:unterminated\n[print:]\n]broken[\n[sla_print:Resin]\n\
             [filament:Acme PLA]\n[filament:Acme PLA]\n[filament:Acme PETG]\n\
             [filament:Shared]\n[filament:Twice]\n[filament:Red\u{1b}]"
        ),
    );
    write(&data.join("vendor/Other.ini"), "[filament:Twice]\n");
    write(&data.join("vendor/notes.txt"), "[filament:Not a bundle]\n");
    write(&data.join("filament/Shared.ini"), "");
    write(
        &data.join("PrusaSlicer.ini"),
        &format!(
            "version = 0\n[vendor:Acme]\nmodel:ONE = 0.4\n[filaments]\nAcme PLA = 1\n\
             Acme PETG = 0\n[presets]\nfilament = {SECRET}\n"
        ),
    );
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer("bench", ["Acme One", "*base*", "Acme PLA"]),
    );
    let slicer = prusa_report(&config);
    assert_eq!(slicer["system_presets_listed"], true);
    assert_eq!(names(&slicer, "printer"), ["Acme One"]);
    assert_eq!(names(&slicer, "print"), ["0.2 mm @ONE"]);
    assert_eq!(
        names(&slicer, "filament"),
        ["Acme PETG", "Acme PLA", "Red", "Shared", "Twice"]
    );
    assert_eq!(preset(&slicer, "Acme PLA")["enabled"], true);
    assert_eq!(preset(&slicer, "Acme PLA")["duplicate"], false);
    assert_eq!(preset(&slicer, "Acme PETG")["enabled"], false);
    assert_eq!(preset(&slicer, "Shared")["own"], true);
    assert_eq!(preset(&slicer, "Shared")["built_in"], true);
    assert_eq!(preset(&slicer, "Shared")["duplicate"], true);
    assert_eq!(preset(&slicer, "Twice")["duplicate"], true);
    assert!(slicer.get("notices").is_none(), "{slicer}");
    assert_eq!(
        slicer["not_found"],
        serde_json::json!([{"kind": "print", "name": "*base*", "printers": ["bench"]}])
    );

    let listed = text(&profiles(&config, &[]).stdout);
    assert!(
        listed.contains("    Acme PETG  (built-in)  (not enabled in PrusaSlicer)\n"),
        "{listed}"
    );
    assert!(!listed.contains('\u{1b}'), "{listed}");
}

#[test]
fn prusa_skips_a_bundle_it_cannot_read_and_lists_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    write(&data.join("vendor/Good.ini"), "[filament:Good PLA]\n");
    std::fs::File::create(data.join("vendor/Huge.ini"))
        .unwrap()
        .set_len((32 << 20) + 1)
        .unwrap();
    let many: String = (0..=20000)
        .map(|index| format!("[print:P{index}]\n"))
        .collect();
    write(&data.join("vendor/Many.ini"), &many);
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer("bench", ["Gone", "Gone", "Good PLA"]),
    );
    let slicer = prusa_report(&config);
    assert_eq!(names(&slicer, "filament"), ["Good PLA"]);
    assert!(names(&slicer, "print").is_empty());
    assert!(preset(&slicer, "Good PLA").get("enabled").is_none());
    assert_eq!(
        slicer["notices"],
        serde_json::json!([
            "Skipped vendor bundle Huge.ini: it is larger than 32 MiB.",
            "Skipped vendor bundle Many.ini: there are more than 20000 preset names.",
            "PrusaSlicer.ini lists no enabled filaments, so built-in filaments are not marked.",
        ])
    );
    // With bundles unread, a name is not reported as missing.
    assert_eq!(slicer["not_found"], serde_json::json!([]));
    assert_eq!(slicer["not_checked"].as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn prusa_does_not_follow_a_linked_bundle_or_vendor_folder() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    write(&outside.join("Away.ini"), "[filament:Away PLA]\n");
    let data = dir.path().join("presets");
    std::fs::create_dir_all(data.join("vendor")).unwrap();
    symlink(outside.join("Away.ini"), data.join("vendor/Away.ini")).unwrap();
    let config = config(dir.path(), "prusaslicer", "");
    let slicer = prusa_report(&config);
    assert!(names(&slicer, "filament").is_empty());
    assert_eq!(
        slicer["notices"],
        serde_json::json!(["Skipped vendor bundle Away.ini: it is a link or not a regular file."])
    );

    std::fs::remove_dir_all(data.join("vendor")).unwrap();
    symlink(&outside, data.join("vendor")).unwrap();
    let slicer = prusa_report(&config);
    assert!(names(&slicer, "filament").is_empty());
}

#[test]
fn a_name_starting_with_a_hyphen_cannot_be_configured() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer("bench", ["ONE", "- default FFF -", "PETG"]),
    );
    let out = profiles(&config, &[]);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("can't start with '-'"), "{error}");
}

#[test]
fn prusa_gives_the_new_name_of_a_renamed_preset() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    write(
        &data.join("vendor/Acme.ini"),
        "[print:*common*]\nrenamed_from = \"Template old\"\n\
         [print:0.20mm NEW @ONE]\nrenamed_from = \"0.20mm SPEED @ONE\"; \"Older\" ;;\n\
         [filament:PLA]\nrenamed_from = Plain\n",
    );
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer("bench", ["Template old", "Older", "Plain"]),
    );
    let slicer = prusa_report(&config);
    assert_eq!(names(&slicer, "print"), ["0.20mm NEW @ONE"]);
    assert_eq!(
        slicer["not_checked"],
        serde_json::json!([
            {"kind": "print", "name": "Older", "printers": ["bench"],
                "renamed_to": ["0.20mm NEW @ONE"]},
            {"kind": "filament", "name": "Plain", "printers": ["bench"], "renamed_to": ["PLA"]},
        ])
    );
    assert_eq!(
        slicer["not_found"],
        serde_json::json!([{"kind": "printer", "name": "Template old", "printers": ["bench"]}])
    );
    let listed = text(&profiles(&config, &[]).stdout);
    assert!(
        listed
            .contains("      This is an old name. Set the print preset to \"0.20mm NEW @ONE\".\n"),
        "{listed}"
    );
}

#[test]
fn prusa_empty_vendor_folder_says_what_to_do_and_checks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("presets");
    std::fs::create_dir_all(data.join("vendor")).unwrap();
    write(&data.join("PrusaSlicer.ini"), "version = 0\n[presets]\n");
    let config = config(
        dir.path(),
        "prusaslicer",
        &printer(
            "bench",
            [
                "Original Prusa MINI & MINI+",
                "0.20mm QUALITY @MINI",
                "Prusament PLA",
            ],
        ),
    );
    let slicer = prusa_report(&config);
    assert_eq!(
        slicer["notices"],
        serde_json::json!([format!(
            "No built-in presets: there is no vendor bundle in {}. Finish PrusaSlicer's setup \
             to install your printer's presets, then list again.",
            data.join("vendor").display()
        )])
    );
    assert_eq!(slicer["not_found"], serde_json::json!([]));
    assert_eq!(slicer["not_checked"].as_array().unwrap().len(), 3);
}

/// Vendor bundles and slicer presets belong to their publishers. Tests write invented ones
/// when they run, so the crate holds no preset file.
#[test]
fn the_crate_holds_no_slicer_preset_file() {
    let mut folders = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                folders.push(path);
                continue;
            }
            seen += 1;
            let preset = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ini") || e.eq_ignore_ascii_case("json"));
            assert!(!preset, "Remove {}: write it in the test.", path.display());
        }
    }
    assert!(seen > 0);
}

#[test]
fn orca_printer_models_are_not_listed_as_presets() {
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("presets/system/Vendor/machine");
    write(
        &machine.join("Example A9.json"),
        r#"{"type":"machine_model","name":"Example A9","nozzle_diameter":"0.4"}"#,
    );
    write(
        &machine.join("Example A9 0.4 nozzle.json"),
        r#"{"type":"machine","name":"Example A9 0.4 nozzle"}"#,
    );
    let config = config(
        dir.path(),
        "orcaslicer",
        &printer("bench", ["Example A9", "P", "F"]),
    );
    let report = json(&profiles(&config, &["--json", "--kind", "printer"]));
    let slicer = &report["slicers"][0];
    assert_eq!(slicer["presets"].as_array().unwrap().len(), 1);
    assert_eq!(slicer["presets"][0]["name"], "Example A9 0.4 nozzle");
    assert_eq!(slicer["not_found"][0]["name"], "Example A9");
}
