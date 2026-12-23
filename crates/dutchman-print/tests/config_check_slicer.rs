//! `config-check --slicer` through the binary, with fake programs and invented presets. A
//! started program would leave a `.started` file, and nothing may be written.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]
use serde_json::Value;
use std::path::{Path, PathBuf};

#[path = "helpers/cli.rs"]
mod cli_helpers;
use cli_helpers::*;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn program(path: PathBuf) -> PathBuf {
    write(&path, "#!/bin/sh\ntouch \"$0.started\"\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

fn printer(id: &str, names: [&str; 3]) -> String {
    format!(
        "[[printers]]\nid = \"{id}\"\nname = \"{id}\"\nmodel = \"Synthetic\"\n\
         printer_profile = \"{}\"\nprint_profile = \"{}\"\nfilament_profile = \"{}\"\n",
        names[0], names[1], names[2]
    )
}

const SLICING: &str = "[backend]\nkind = \"simulated\"\nslice = true\n";

/// One `[slicers.main]` with its data folder in `root/presets`, for simulated printers.
fn text(root: &Path, kind: &str, program: &Path, printers: &str) -> String {
    format!(
        "{SLICING}[slicers.main]\nkind = \"{kind}\"\npath = '{}'\ndatadir = '{}'\n{printers}",
        program.display(),
        root.join("presets").display()
    )
}

fn cura(program: &Path, definition: &Path, settings: &Path) -> String {
    format!(
        "{SLICING}[slicers.engine]\nkind = \"cura\"\npath = '{}'\ndefinition = '{}'\nsettings = ['{}']\n{PRINTER}",
        program.display(),
        definition.display(),
        settings.display()
    )
}

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        }
        found.push(path);
    }
    found.sort();
}

/// Runs both forms, checks that they agree, that nothing was written or started and that
/// every item not found has a message, and returns the JSON report.
fn both(root: &Path, text: &str, code: i32) -> Value {
    let path = config(root, text);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    files(root, &mut before);
    let human = run(root, &path, &["config-check", "--slicer"]);
    let out = run(root, &path, &["config-check", "--slicer", "--json"]);
    files(root, &mut after);
    assert_eq!(before, after);
    let shown = String::from_utf8(human.stdout.clone()).unwrap();
    assert_eq!(human.status.code(), Some(code), "{shown}{}", stderr(&human));
    assert_eq!(out.status.code(), Some(code), "{shown}{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], code == 0, "{report}");
    for item in report["slicer_checks"].as_array().unwrap() {
        let result = item["result"].as_str().unwrap();
        assert_eq!(result == "found", item["message"].is_null(), "{item}");
        let start = match result {
            "found" => "Found: ",
            "missing" => "Missing: ",
            "cannot_tell" => "Cannot tell: ",
            "refused" => "Refused: ",
            "note" => "Note: ",
            "not_needed" => "Nothing to check: ",
            other => panic!("{other}"),
        };
        let key = item["key"].as_str().unwrap();
        let message = item["message"].as_str().unwrap_or_default();
        assert!(
            shown
                .lines()
                .any(|l| l.starts_with(start) && l.contains(key) && l.contains(message)),
            "{item}\n{shown}"
        );
    }
    report
}

/// The result of each item whose key ends in `key`, in order.
fn results(report: &Value, key: &str) -> Vec<String> {
    items(report, key)
        .iter()
        .map(|item| item["result"].as_str().unwrap().to_owned())
        .collect()
}

fn items<'a>(report: &'a Value, key: &str) -> Vec<&'a Value> {
    report["slicer_checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["key"].as_str().unwrap().ends_with(key))
        .collect()
}

fn says(report: &Value, key: &str, part: &str) {
    let found = items(report, key);
    assert!(
        found
            .iter()
            .any(|item| item["message"].as_str().is_some_and(|m| m.contains(part))),
        "{part} in {report}"
    );
}

#[test]
fn output_without_the_option_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let presets = root.path().join("presets");
    std::fs::create_dir(&presets).unwrap();
    let path = config(
        root.path(),
        &text(
            root.path(),
            "orcaslicer",
            &slicer,
            &printer("bench", ["Gone", "Gone", "Gone"]),
        ),
    );
    let out = run(root.path(), &path, &["config-check"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let access = if cfg!(unix) { "Access: only you\n" } else { "" };
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "Config: {} (from --config)\n{access}Backend: simulated\n\
             Printer bench: bench (simulated); can monitor, prepare, start, pause, resume, cancel, stop, clear; slicer main\n\
             Slicer main (orcaslicer): {}\n\
             Everything needed is there. Nothing was contacted or started.\n",
            path.display(),
            slicer.display()
        )
    );
    let mut plain = json(run(root.path(), &path, &["config-check", "--json"]));
    let keys: Vec<_> = plain.as_object().unwrap().keys().cloned().collect();
    let mut expected = ["config", "backend", "printers", "slicers", "problems", "ok"];
    expected.sort_unstable();
    let mut sorted = keys;
    sorted.sort_unstable();
    assert_eq!(sorted, expected);

    // With the option, only a field is added; here the missing presets also change `ok`.
    let out = run(root.path(), &path, &["config-check", "--slicer", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let mut with: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(with
        .as_object_mut()
        .unwrap()
        .remove("slicer_checks")
        .is_some());
    plain["ok"] = false.into();
    assert_eq!(with, plain);
}

#[test]
fn orca_presets_found_missing_and_refused() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let data = root.path().join("presets");
    write(
        &data.join("system/Vendor/machine/m.json"),
        "{\"name\":\"Machine\",\"inherits\":\"base\"}",
    );
    write(
        &data.join("system/Vendor/machine/base.json"),
        "{\"name\":\"base\",\"instantiation\":\"false\"}",
    );
    write(
        &data.join("system/Vendor/process/p.json"),
        "{\"name\":\"Fine\"}",
    );
    write(&data.join("user/1/filament/f.json"), "{\"name\":\"PLA\"}");
    let good = printer("good", ["Machine", "Fine", "PLA"]);
    let config_text =
        |more: &str| text(root.path(), "orcaslicer", &slicer, &format!("{good}{more}"));
    let report = both(root.path(), &config_text(""), 0);
    assert_eq!(report["slicer_checks"].as_array().unwrap().len(), 4);
    assert_eq!(results(&report, "path"), ["found"]);
    assert_eq!(results(&report, "_profile"), ["found"; 3]);

    write(
        &data.join("user/1/process/orphan.json"),
        "{\"name\":\"Orphan\",\"inherits\":\"Lost parent\"}",
    );
    let bad = printer("bad", ["Gone", "Orphan", "PLA"]);
    let report = both(root.path(), &config_text(&bad), 1);
    assert_eq!(report["problems"], serde_json::json!([]));
    assert_eq!(results(&report, "printer_profile"), ["found", "missing"]);
    assert_eq!(results(&report, "print_profile"), ["found", "missing"]);
    assert_eq!(results(&report, "filament_profile"), ["found", "found"]);
    let gone = items(&report, "printer_profile")[1];
    assert_eq!(gone["printer"], "bad");
    assert_eq!(gone["value"], "Gone");
    says(&report, "printer_profile", "printer_profile of printer bad");
    says(&report, "printer_profile", "slicers.main.datadir");
    says(&report, "print_profile", "\"Lost parent\"");

    // Two presets with one name, or a damaged file: preparation is certain to refuse.
    write(&data.join("user/1/process/p.json"), "{\"name\":\"Fine\"}");
    write(&data.join("user/1/filament/broken.json"), "{");
    let report = both(root.path(), &config_text(""), 1);
    assert_eq!(report["problems"], serde_json::json!([]));
    assert_eq!(results(&report, "printer_profile"), ["found"]);
    assert_eq!(results(&report, "print_profile"), ["refused"]);
    assert_eq!(results(&report, "filament_profile"), ["refused"]);
    says(&report, "print_profile", "is ambiguous");
    says(&report, "filament_profile", "Cannot read Orca preset JSON");
}

#[test]
fn orca_parent_chains_that_go_in_a_circle_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let data = root.path().join("presets");
    write(
        &data.join("user/1/machine/a.json"),
        "{\"name\":\"A\",\"inherits\":\"B\"}",
    );
    write(
        &data.join("user/1/machine/b.json"),
        "{\"name\":\"B\",\"inherits\":\"A\"}",
    );
    write(&data.join("user/1/process/p.json"), "{\"name\":\"Fine\"}");
    write(
        &data.join("user/1/filament/f.json"),
        "{\"name\":\"PLA\",\"inherits\":7}",
    );
    let config_text = text(
        root.path(),
        "orcaslicer",
        &slicer,
        &printer("bench", ["A", "Fine", "PLA"]),
    );
    let report = both(root.path(), &config_text, 1);
    assert_eq!(results(&report, "printer_profile"), ["refused"]);
    assert_eq!(results(&report, "print_profile"), ["found"]);
    assert_eq!(results(&report, "filament_profile"), ["refused"]);
    says(&report, "printer_profile", "has cyclic inheritance");
    says(
        &report,
        "filament_profile",
        "inheritance is not supported yet",
    );
}

#[test]
fn prusa_names_are_judged_by_the_profiles_listing() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let data = root.path().join("presets");
    write(&data.join("printer/My MINI.ini"), "");
    write(&data.join("filament/My PLA.ini"), "");
    let printers = printer("bench", ["My MINI", "Old print", "My PLA"])
        + &printer("other", ["Built in", "Gone print", "My PLA"]);
    let config_text = text(root.path(), "prusaslicer", &slicer, &printers);

    // Without a vendor bundle a name may be built in.
    let report = both(root.path(), &config_text, 0);
    assert_eq!(
        results(&report, "printer_profile"),
        ["found", "cannot_tell"]
    );
    assert_eq!(results(&report, "print_profile"), ["cannot_tell"; 2]);
    says(&report, "print_profile", "could not read");

    write(
        &data.join("vendor/Synthetic.ini"),
        "[printer:Built in]\n[print:New print]\nrenamed_from = \"Old print\"\n",
    );
    let report = both(root.path(), &config_text, 1);
    assert_eq!(results(&report, "printer_profile"), ["found", "found"]);
    assert_eq!(
        results(&report, "print_profile"),
        ["cannot_tell", "missing"]
    );
    assert_eq!(results(&report, "filament_profile"), ["found", "found"]);
    says(&report, "print_profile", "\"New print\"");
    says(&report, "print_profile", "print_profile of printer other");

    let without = text(
        root.path(),
        "prusaslicer",
        &slicer,
        &printer("bench", ["My MINI", "Old print", "My PLA"]),
    );
    let path = config(root.path(), &without);
    let report = both(root.path(), &without, 0);
    assert_eq!(results(&report, "print_profile"), ["cannot_tell"]);
    let out = run(root.path(), &path, &["config-check", "--slicer"]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.contains("but 1 of the slicer checks cannot tell"),
        "{shown}"
    );
    assert!(!shown.contains("Everything needed is there"), "{shown}");
}

#[cfg(unix)]
#[test]
fn a_linked_prusa_preset_is_not_called_missing() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let data = root.path().join("presets");
    write(&data.join("vendor/Synthetic.ini"), "[printer:Built in]\n");
    write(&root.path().join("outside/Linked.ini"), "");
    std::fs::create_dir(data.join("filament")).unwrap();
    std::os::unix::fs::symlink(
        root.path().join("outside/Linked.ini"),
        data.join("filament/Linked.ini"),
    )
    .unwrap();
    std::os::unix::fs::symlink(root.path().join("outside"), data.join("print")).unwrap();
    let config_text = text(
        root.path(),
        "prusaslicer",
        &slicer,
        &printer("bench", ["Built in", "Linked", "Linked"]),
    );
    let report = both(root.path(), &config_text, 0);
    assert_eq!(results(&report, "print_profile"), ["cannot_tell"]);
    assert_eq!(results(&report, "filament_profile"), ["cannot_tell"]);
    says(&report, "filament_profile", "are not followed");
    let path = root.path().join("config.toml");
    let out = run(root.path(), &path, &["profiles"]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains("are not followed"), "{shown}");
}

#[test]
fn a_printer_for_sliced_files_has_nothing_to_check() {
    let root = tempfile::tempdir().unwrap();
    let config_text = format!(
        "[backend]\nkind = \"simulated\"\n{}slicer = \"none\"\n",
        PRINTER
    );
    let report = both(root.path(), &config_text, 0);
    assert_eq!(report["slicer_checks"].as_array().unwrap().len(), 1);
    assert_eq!(results(&report, "slicer"), ["not_needed"]);
    says(&report, "slicer", "already sliced files");
}

#[test]
fn program_missing_not_executable_or_not_used() {
    let root = tempfile::tempdir().unwrap();
    let absent = root.path().join("absent");
    let printers = printer("bench", ["A", "B", "C"]);
    let without_datadir = format!(
        "{SLICING}[slicer]\nkind = \"orcaslicer\"\npath = '{}'\n{printers}",
        absent.display()
    );
    let report = both(root.path(), &without_datadir, 1);
    assert_eq!(results(&report, "slicer.path"), ["missing"]);
    says(&report, "slicer.path", "set slicer.path");
    // Where the presets are depends on the program.
    assert_eq!(results(&report, "_profile"), ["cannot_tell"; 3]);

    // No printer slices, so only the option finds the missing program.
    let idle = without_datadir.replace("slice = true", "slice = false");
    let path = config(root.path(), &idle);
    let out = run(root.path(), &path, &["config-check"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report = both(root.path(), &idle, 0);
    assert_eq!(report["slicer_checks"].as_array().unwrap().len(), 1);
    assert_eq!(results(&report, "slicer.path"), ["note"]);
    says(&report, "slicer.path", "No printer uses this slicer");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        write(&absent, "");
        std::fs::set_permissions(&absent, std::fs::Permissions::from_mode(0o600)).unwrap();
        let report = both(root.path(), &idle, 0);
        says(&report, "slicer.path", "not executable");
    }
}

#[cfg(unix)]
#[test]
fn a_wrapper_script_or_a_program_on_the_search_path_is_found() {
    let root = tempfile::tempdir().unwrap();
    let wrapper = program(root.path().join("run my slicer.sh"));
    let report = both(
        root.path(),
        &text(root.path(), "prusaslicer", &wrapper, ""),
        0,
    );
    assert_eq!(results(&report, "path"), ["found"]);

    let bin = root.path().join("bin");
    let slicer = program(bin.join("prusa-slicer"));
    let path = config(
        root.path(),
        &format!("{SLICING}[slicer]\nkind = \"prusaslicer\"\n"),
    );
    let out = cli(root.path(), &path)
        .args(["config-check", "--slicer", "--json"])
        .env("PATH", &bin)
        .output()
        .unwrap();
    let report = json(out);
    assert_eq!(
        report["slicer_checks"][0]["value"],
        slicer.display().to_string()
    );
    assert!(!bin.join("prusa-slicer.started").exists());
}

#[test]
fn cura_files_found_missing_and_not_json() {
    let root = tempfile::tempdir().unwrap();
    let engine = program(root.path().join("engine"));
    let definition = root.path().join("printer.def.json");
    let settings = root.path().join("quality.json");
    write(&definition, "{}");
    write(&settings, "{\"a\": 1}");
    let config_text = cura(&engine, &definition, &settings);
    let report = both(root.path(), &config_text, 0);
    assert_eq!(report["slicer_checks"].as_array().unwrap().len(), 3);
    assert_eq!(results(&report, ".definition"), ["found"]);
    assert_eq!(results(&report, ".settings"), ["found"]);

    write(&settings, "not JSON");
    let report = both(root.path(), &config_text, 1);
    assert_eq!(results(&report, ".settings"), ["missing"]);
    says(&report, ".settings", "change slicers.engine.settings");

    // The loader refuses this config without naming the file; the option names it.
    std::fs::remove_file(&settings).unwrap();
    let report = both(root.path(), &config_text, 1);
    assert_eq!(report["problems"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(results(&report, ".definition"), ["found"]);
    assert_eq!(results(&report, ".settings"), ["missing"]);
    assert_eq!(
        items(&report, ".settings")[0]["value"],
        settings.display().to_string()
    );
}

#[test]
fn printers_that_do_not_slice_have_no_preset_checks() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    let config_text = format!(
        "[backend]\nkind = \"printers\"\n[slicers.main]\nkind = \"prusaslicer\"\npath = '{}'\n\
         [[printers]]\nid = \"resin\"\nname = \"Resin\"\nmodel = \"Synthetic\"\n\
         kind = \"elegoo-sdcp\"\nhost = \"127.0.0.1\"\nprofile = \"resin\"\n",
        slicer.display()
    );
    let report = both(root.path(), &config_text, 0);
    assert_eq!(results(&report, "path"), ["found"]);
    assert_eq!(report["slicer_checks"].as_array().unwrap().len(), 1);
}

#[test]
fn private_values_reused_as_names_are_hidden() {
    let root = tempfile::tempdir().unwrap();
    let slicer = program(root.path().join("slicer"));
    std::fs::create_dir(root.path().join("presets")).unwrap();
    let config_text = format!(
        "[backend]\nkind = \"printers\"\n[slicers.SyntheticApiKey123]\nkind = \"orcaslicer\"\n\
         path = '{}'\ndatadir = '{}'\n{}kind = \"octoprint\"\n\
         url = \"http://127.0.0.1:9\"\napi_key = \"SyntheticApiKey123\"\n",
        slicer.display(),
        root.path().join("presets").display(),
        printer("bench", ["for SyntheticApiKey123", "at 127.0.0.1", "PLA"])
    );
    let report = both(root.path(), &config_text, 1);
    assert_eq!(results(&report, "_profile"), ["missing"; 3]);
    assert_eq!(items(&report, "printer_profile")[0]["value"], "[redacted]");
    says(&report, "printer_profile", "slicers.[redacted].datadir");
    let path = root.path().join("config.toml");
    let human = run(root.path(), &path, &["config-check", "--slicer"]);
    let shown = format!("{report}{}", String::from_utf8_lossy(&human.stdout));
    for private in ["SyntheticApiKey123", "127.0.0.1"] {
        assert!(!shown.contains(private), "{private} in {shown}");
    }
}
