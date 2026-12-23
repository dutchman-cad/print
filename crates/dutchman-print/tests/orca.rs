//! What OrcaSlicer 2.3.0 was seen to refuse, repeated by scripts. No installed slicer runs here.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use dutchman_print::backend::Options;
use dutchman_print::config::Printer;
use dutchman_print::slicer::{Config, OutputKind, Prepared, Slicer};
use std::io::Write as _;
use std::path::{Path, PathBuf};

struct Bench {
    _temp: tempfile::TempDir,
    dir: PathBuf,
}

impl Bench {
    /// A slicer that adds its arguments to `runs`, one line for each run, then does `script`.
    fn new(script: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        for (category, name) in [
            ("machine", "Machine"),
            ("process", "Draft"),
            ("filament", "PLA"),
        ] {
            let preset = serde_json::json!({ "name": name });
            write(
                &dir.join(format!("presets/user/default/{category}/p.json")),
                &preset,
            );
        }
        archive(&dir.join("input.3mf"), &[("3D/a.model", "<model/>")]);
        // Written by a child process, so no other test thread holds it open when it runs.
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
            .arg(dir.join("slicer"))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let text = format!("#!/bin/sh\necho \"$*\" >> runs\n{script}\n");
        let mut stdin = writer.stdin.take().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        drop(stdin);
        assert!(writer.wait().unwrap().success());
        Self { _temp: temp, dir }
    }

    async fn prepare(&self, print_profile: &str) -> Result<Prepared, String> {
        let config = Config {
            kind: "orcaslicer".into(),
            path: Some(self.dir.join("slicer")),
            datadir: Some(self.dir.join("presets")),
            definition: None,
            settings: Vec::new(),
            timeout_seconds: 30,
        };
        let printer = Printer {
            printer_profile: Some("Machine".into()),
            print_profile: Some(print_profile.into()),
            filament_profile: Some("PLA".into()),
            ..Default::default()
        };
        Slicer::new(config)
            .unwrap()
            .prepare(
                &self.dir.join("input.3mf"),
                &printer,
                &Options::default(),
                OutputKind::ThreeMf,
            )
            .await
    }

    fn runs(&self) -> Vec<String> {
        let runs = std::fs::read_to_string(self.dir.join("runs")).unwrap_or_default();
        runs.lines().map(str::to_owned).collect()
    }
}

fn write(path: &Path, preset: &serde_json::Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, preset.to_string()).unwrap();
}

fn archive(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

const NEWER: &str = "echo '[error] Version Check: File Version 9.3.0.0 not supported by current cli version 01.02.03.04'; exit 232";

#[tokio::test]
async fn a_project_of_a_newer_version_is_sliced_with_the_option_for_it() {
    let bench = Bench::new(&format!(
        "case \"$*\" in *--allow-newer-file=1*) cp result.3mf sliced.3mf;; *) {NEWER};; esac"
    ));
    archive(
        &bench.dir.join("result.3mf"),
        &[
            (
                "Metadata/plate_2.gcode",
                "; total layer number: 20\nG1 X0\n",
            ),
            (
                "Metadata/plate_1.gcode",
                "; total layer number: 10\nG1 X0\n",
            ),
        ],
    );
    let prepared = bench.prepare("Draft").await.unwrap();
    let runs = bench.runs();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1], format!("{} --allow-newer-file=1", runs[0]));
    assert_eq!((prepared.plate, prepared.estimate.layers), (1, Some(10)));
    let note = prepared.estimate.note.unwrap();
    for part in [
        "2 plates with parts; only plate 1",
        "saved by a newer version",
    ] {
        assert!(note.contains(part), "{note}");
    }
}

#[tokio::test]
async fn a_repeated_refusal_ends_the_preparation() {
    let bench = Bench::new(NEWER);
    let error = bench.prepare("Draft").await.err().unwrap();
    assert!(error.contains("Version Check"), "{error}");
    assert_eq!(bench.runs().len(), 2);

    let bench = Bench::new("echo 'bwrap: no source folder' >&2; exit 1");
    let error = bench.prepare("Draft").await.err().unwrap();
    assert!(error.contains("Flatpak could not start"), "{error}");
    assert_eq!(bench.runs().len(), 2);

    // Every other failure is final at once.
    let bench = Bench::new("echo 'process not compatible with printer.'; exit 239");
    let error = bench.prepare("Draft").await.err().unwrap();
    assert!(
        error.starts_with("Slicer failed (exit status: 239). The print profile is not made"),
        "{error}"
    );
    assert_eq!(bench.runs().len(), 1);
}

#[tokio::test]
async fn a_printer_preset_without_an_extruder_reset_gets_one_in_a_copy() {
    let bench = Bench::new("cp result.3mf sliced.3mf");
    archive(
        &bench.dir.join("result.3mf"),
        &[("Metadata/plate_1.gcode", "G1 X0\n")],
    );
    let installed = bench.dir.join("presets/user/default/machine/p.json");
    let preset =
        serde_json::json!({"name":"Machine","gcode_flavor":"marlin","layer_change_gcode":"M73 L1"});
    write(&installed, &preset);
    bench.prepare("Draft").await.unwrap();
    let used = bench.dir.join("dutchman-machine.json");
    assert!(bench.runs()[0].contains(&format!("--load-settings={};", used.display())));
    let used: serde_json::Value = serde_json::from_slice(&std::fs::read(used).unwrap()).unwrap();
    assert_eq!(used["before_layer_change_gcode"], "G92 E0");
    assert_eq!(used["layer_change_gcode"], "M73 L1");
    let kept: serde_json::Value =
        serde_json::from_slice(&std::fs::read(installed).unwrap()).unwrap();
    assert_eq!(kept, preset);
}

#[tokio::test]
async fn a_missing_parent_names_the_preset_that_needs_it() {
    let bench = Bench::new("exit 0");
    let folder = bench.dir.join("presets/user/default");
    let child = serde_json::json!({"name":"Mine","inherits":"Gone"});
    write(&folder.join("process/mine.json"), &child);
    let error = bench.prepare("Mine").await.err().unwrap();
    assert!(
        error.starts_with(
            "Orca profile \"Gone\" was not found. Profile \"Mine\" inherits from it. Searched "
        ),
        "{error}"
    );
    // A printer model description is no preset, so it is refused before the slicer runs.
    let model = serde_json::json!({"name":"Machine","type":"machine_model"});
    write(&folder.join("machine/p.json"), &model);
    let error = bench.prepare("Draft").await.err().unwrap();
    assert!(
        error.starts_with("Orca profile \"Machine\" was not found. Searched "),
        "{error}"
    );
    assert!(bench.runs().is_empty());
}
