//! Only the Rust fake slicer runs here, regardless of installed slicers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use dutchman_print::backend::{Backend, Options};
use dutchman_print::config::Printer;
use dutchman_print::slicer::{Config, OutputKind, Slicer};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn config(dir: &Path, kind: &str) -> Config {
    Config {
        kind: kind.into(),
        path: Some(PathBuf::from(env!("CARGO_BIN_EXE_dutchman-fake-slicer"))),
        datadir: Some(dir.join("presets")),
        definition: None,
        settings: Vec::new(),
        timeout_seconds: 10,
    }
}
fn printer() -> Printer {
    Printer {
        file_setup: Default::default(),
        id: "demo".into(),
        name: "Demo".into(),
        model: "Example".into(),
        printer_profile: Some("Machine".into()),
        print_profile: Some("Draft".into()),
        filament_profile: Some("PLA".into()),
        ..Default::default()
    }
}
fn input(dir: &Path) -> PathBuf {
    use std::io::Write as _;
    let path = dir.join("input.3mf");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap();
    path
}
fn expected(dir: &Path, kind: &str) {
    let mut args = vec![format!("--datadir={}", dir.join("presets").display())];
    if kind == "prusaslicer" {
        args.extend([
            "--export-gcode".into(),
            "--no-binary-gcode".into(),
            format!("--output={}", dir.join("sliced.gcode").display()),
            "--printer-profile=Machine".into(),
            "--print-profile=Fine ; profile".into(),
            "--material-profile=PLA".into(),
        ]);
    } else {
        for (category, name) in [
            ("machine", "Machine"),
            ("process", "Fine ; profile"),
            ("filament", "PLA"),
        ] {
            let path = dir.join("presets/user/default").join(category);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("unrelated-filename.json"),
                serde_json::json!({"name":name}).to_string(),
            )
            .unwrap();
        }
        args.extend([
            format!(
                "--load-filaments={}",
                dir.join("presets/user/default/filament/unrelated-filename.json")
                    .display()
            ),
            format!(
                "--load-settings={};{}",
                dir.join("presets/user/default/machine/unrelated-filename.json")
                    .display(),
                dir.join("presets/user/default/process/unrelated-filename.json")
                    .display()
            ),
            "--slice=0".into(),
            "--export-3mf=sliced.3mf".into(),
            format!("--outputdir={}", dir.display()),
        ]);
    }
    args.push(dir.join("input.3mf").display().to_string());
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_vec(&args).unwrap(),
    )
    .unwrap();
}
fn options() -> Options {
    Options {
        print_profile: Some("Fine ; profile".into()),
        // Job names remain metadata and must never become slicer arguments.
        name: Some("--post-process=metadata-only".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn commands_outputs_profiles_and_previews() {
    for kind in ["prusaslicer", "orcaslicer"] {
        for output in [OutputKind::Gcode, OutputKind::ThreeMf] {
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path().canonicalize().unwrap();
            let input = input(&dir);
            expected(&dir, kind);
            let prepared = Slicer::new(config(&dir, kind))
                .unwrap()
                .prepare(&input, &printer(), &options(), output)
                .await
                .unwrap();
            assert_eq!(prepared.estimate.seconds, Some(123));
            assert_eq!(prepared.estimate.filament_mm, Some(450.0));
            assert_eq!(prepared.estimate.filament_g, Some(1.5));
            assert_eq!(prepared.estimate.layers, Some(12));
            assert!(std::fs::read(prepared.estimate.preview.unwrap())
                .unwrap()
                .starts_with(b"\x89PNG"));
            if output == OutputKind::ThreeMf {
                let mut zip =
                    zip::ZipArchive::new(std::fs::File::open(prepared.path).unwrap()).unwrap();
                assert!(zip.by_name("Metadata/plate_1.gcode").is_ok());
            } else {
                assert!(std::fs::read_to_string(prepared.path)
                    .unwrap()
                    .contains("G1 X0"));
            }
        }
    }
}
#[tokio::test]
async fn failures_are_bounded_and_missing_profiles_name_folders() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let input = input(&dir);
    expected(&dir, "prusaslicer");
    std::fs::write(dir.join("mode"), "fail").unwrap();
    let error = Slicer::new(config(&dir, "prusaslicer"))
        .unwrap()
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    assert!(error.contains("last stderr") && error.contains("last stdout"));
    assert!(error.len() < 17000);
    let error = Slicer::new(config(&dir, "orcaslicer"))
        .unwrap()
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    assert!(
        error.contains("Machine")
            && error.contains(&dir.join("presets/user").display().to_string())
            && error.contains(&dir.join("presets/system").display().to_string())
    );
}
#[test]
fn missing_executable_and_unknown_kind() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), "prusaslicer");
    cfg.path = Some(dir.path().join("never-installed"));
    let error = Slicer::new(cfg.clone()).err().unwrap();
    assert!(error.contains("slicer.path") && error.contains("prusaslicer"));
    cfg.kind = "future-slicer".into();
    assert!(Slicer::new(cfg).err().unwrap().contains("future-slicer"));
}
#[tokio::test]
async fn timeout_and_drop_kill_the_child() {
    for drop_request in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = input(&dir);
        expected(&dir, "prusaslicer");
        std::fs::write(dir.join("mode"), "sleep").unwrap();
        let mut cfg = config(&dir, "prusaslicer");
        cfg.timeout_seconds = 1;
        let handle = tokio::spawn(async move {
            Slicer::new(cfg)
                .unwrap()
                .prepare(&input, &printer(), &options(), OutputKind::Gcode)
                .await
        });
        tokio::time::timeout(Duration::from_secs(30), async {
            while !dir.join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if drop_request {
            handle.abort();
            let _ = handle.await;
        } else {
            let error = handle.await.unwrap().err().unwrap();
            assert!(error.contains("timed out") && error.contains("waiting for slice"));
        }
        // Real time is required: the external fixture writes finished after three
        // seconds on its own clock. Virtual time would miss a surviving child.
        tokio::time::sleep(Duration::from_millis(3200)).await;
        assert!(!dir.join("finished").exists());
    }
}
#[tokio::test]
async fn simulated_backend_slices_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let input = input(&dir);
    expected(&dir, "prusaslicer");
    let cfg = dutchman_print::config::Config {
        cost: None,

        history: Default::default(),
        access: Vec::new(),
        backend: dutchman_print::config::Backend {
            kind: "simulated".into(),
            slice: true,
        },
        slicer: Some(config(&dir, "prusaslicer")),
        slicers: Default::default(),
        mqtt: None,
        messages: Vec::new(),
        notify: None,
        folders: Vec::new(),
        slicer_upload: Default::default(),
        printers: vec![printer()],
        server: Default::default(),
        projects: Default::default(),
    };
    let backend = dutchman_print::simulated::Simulated::new(
        cfg,
        Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let estimate = backend
        .prepare("test", &input, "demo", options())
        .await
        .unwrap();
    assert_eq!(estimate.seconds, Some(123));
    assert!(estimate.preview.is_some());
    assert_eq!(backend.job("test").await.unwrap().estimate.layers, Some(12));
}

#[tokio::test]
async fn orca_system_presets_and_ambiguous_names() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    expected(&dir, "orcaslicer");
    let old = dir.join("presets/user/default/machine");
    let new = dir.join("presets/system/Example/machine");
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::rename(&old, &new).unwrap();
    let args = std::fs::read_to_string(dir.join("expected.json")).unwrap();
    let mut args: Vec<String> = serde_json::from_str(&args).unwrap();
    for arg in &mut args {
        *arg = arg.replace(&old.display().to_string(), &new.display().to_string());
    }
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_vec(&args).unwrap(),
    )
    .unwrap();
    let slicer = Slicer::new(config(&dir, "orcaslicer")).unwrap();
    assert!(slicer
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .is_ok());
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("duplicate.json"), r#"{"name":"Machine"}"#).unwrap();
    let error = slicer
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    assert!(error.contains("ambiguous") && error.contains("Machine"));
}

#[test]
fn config_defaults_and_requirements() {
    let text = "[backend]\nkind = 'simulated'\nslice = true\n[slicer]\nkind = 'prusaslicer'\n";
    let cfg: dutchman_print::config::Config = toml::from_str(text).unwrap();
    let slicer = cfg.slicer.unwrap();
    assert_eq!(slicer.timeout_seconds, 600);
    assert!(slicer.path.is_none() && slicer.datadir.is_none());
    let cfg = toml::from_str("[backend]\nkind = 'simulated'\nslice = true\n").unwrap();
    assert!(dutchman_print::simulated::Simulated::new(
        cfg,
        Arc::new(dutchman_print::simulated::SystemClock::default())
    )
    .err()
    .unwrap()
    .contains("[slicer]"));
}

#[tokio::test]
async fn missing_estimates_stay_absent() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    expected(&dir, "prusaslicer");
    std::fs::write(dir.join("mode"), "missing").unwrap();
    let prepared = Slicer::new(config(&dir, "prusaslicer"))
        .unwrap()
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(prepared.estimate).unwrap(),
        serde_json::json!({})
    );
}

#[tokio::test]
async fn slicer_refuses_option_like_profiles_before_running() {
    let dir = tempfile::tempdir().unwrap();
    for kind in ["prusaslicer", "orcaslicer"] {
        let slicer = Slicer::new(config(dir.path(), kind)).unwrap();
        for field in 0..3 {
            for in_options in [false, true] {
                let mut printer = printer();
                let mut options = Options::default();
                let profiles = if in_options {
                    [
                        &mut options.printer_profile,
                        &mut options.print_profile,
                        &mut options.filament_profile,
                    ]
                } else {
                    [
                        &mut printer.printer_profile,
                        &mut printer.print_profile,
                        &mut printer.filament_profile,
                    ]
                };
                *profiles.into_iter().nth(field).unwrap() = Some("--post-process=command".into());
                let error = slicer
                    .prepare(
                        &dir.path().join("not-read.3mf"),
                        &printer,
                        &options,
                        OutputKind::Gcode,
                    )
                    .await
                    .err()
                    .unwrap();
                assert_eq!(
                    error,
                    "Profile names can't start with '-'. Choose a name without a leading hyphen."
                );
                assert!(!dir.path().join("started").exists());
            }
        }
    }
}

#[test]
fn named_slicer_resolution_errors_and_shorthand() {
    let mut cfg: dutchman_print::config::Config = toml::from_str(
        "[backend]\nkind='simulated'\nslice=true\n[slicers.prusa]\nkind='prusaslicer'\n[slicers.orca]\nkind='orcaslicer'\n",
    ).unwrap();
    let mut p = printer();
    p.kind = Some("prusalink".into());
    assert_eq!(cfg.slicer_for(&p).unwrap().kind, "prusaslicer");
    p.kind = Some("bambu".into());
    assert_eq!(cfg.slicer_for(&p).unwrap().kind, "orcaslicer");
    cfg.slicers
        .insert("other".into(), cfg.slicers["orca"].clone());
    assert!(cfg.slicer_for(&p).err().unwrap().contains("ambiguous"));
    p.slicer = Some("orca".into());
    assert_eq!(cfg.slicer_for(&p).unwrap().kind, "orcaslicer");
    p.slicer = Some("prusa".into());
    assert!(cfg
        .slicer_for(&p)
        .err()
        .unwrap()
        .contains("requires orcaslicer"));
    p.slicer = Some("absent".into());
    assert!(cfg.slicer_for(&p).err().unwrap().contains("unknown slicer"));
    p.slicer = None;
    cfg.slicers.remove("orca");
    cfg.slicers.remove("other");
    assert!(cfg
        .slicer_for(&p)
        .err()
        .unwrap()
        .contains("needs a slicer of kind orcaslicer"));
    cfg.slicer = Some(cfg.slicers["prusa"].clone());
    assert!(dutchman_print::simulated::Simulated::new(
        cfg,
        Arc::new(dutchman_print::simulated::SystemClock::default())
    )
    .err()
    .unwrap()
    .contains("not both"));
}

#[tokio::test]
async fn simulated_mixed_slicers_prepare_independently() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut cfg: dutchman_print::config::Config =
        toml::from_str("[backend]\nkind='simulated'\nslice=true\n").unwrap();
    let mut inputs = Vec::new();
    for (id, kind, slicer_kind) in [
        ("mini", "prusalink", "prusaslicer"),
        ("a1", "bambu", "orcaslicer"),
    ] {
        let dir = root.join(id);
        std::fs::create_dir(&dir).unwrap();
        inputs.push(input(&dir));
        expected(&dir, slicer_kind);
        cfg.slicers.insert(id.into(), config(&dir, slicer_kind));
        let mut p = printer();
        p.id = id.into();
        p.kind = Some(kind.into());
        cfg.printers.push(p);
    }
    let backend = dutchman_print::simulated::Simulated::new(
        cfg,
        Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    for (id, input) in ["mini", "a1"].into_iter().zip(inputs) {
        assert_eq!(
            backend
                .prepare(id, &input, id, options())
                .await
                .unwrap()
                .seconds,
            Some(123)
        );
        assert!(root.join(id).join("started").is_file());
    }
}

#[tokio::test]
async fn cura_prepares_a_simulated_job_with_estimates() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    let definition = dir.join("machine definition.json");
    let settings = dir.join("material settings.json");
    std::fs::write(&definition, "{}").unwrap();
    std::fs::write(&settings, "{}").unwrap();
    let mut slicer = config(&dir, "cura");
    slicer.datadir = None;
    slicer.definition = Some(definition.clone());
    slicer.settings = vec![settings.clone()];
    let args: Vec<String> = vec![
        "slice".into(),
        "-j".into(),
        definition.display().to_string(),
        "-j".into(),
        settings.display().to_string(),
        "-o".into(),
        dir.join("sliced.gcode").display().to_string(),
        "-l".into(),
        input.display().to_string(),
    ];
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_vec(&args).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("output.gcode"),
        ";FLAVOR:Marlin
;TIME:123
;Filament used: 0.45m
G1 X0
",
    )
    .unwrap();
    let mut p = printer();
    p.printer_profile = None;
    p.print_profile = None;
    p.filament_profile = None;
    let cfg = dutchman_print::config::Config {
        cost: None,

        history: Default::default(),
        access: Vec::new(),
        backend: dutchman_print::config::Backend {
            kind: "simulated".into(),
            slice: true,
        },
        slicer: Some(slicer),
        slicers: Default::default(),
        mqtt: None,
        messages: Vec::new(),
        notify: None,
        folders: Vec::new(),
        slicer_upload: Default::default(),
        printers: vec![p],
        server: Default::default(),
        projects: Default::default(),
    };
    let backend = dutchman_print::simulated::Simulated::new(
        cfg,
        Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let named = Options {
        filament_profile: Some("PLA".into()),
        ..Default::default()
    };
    let refused = backend.prepare("named", &input, "demo", named).await;
    assert!(matches!(
        refused,
        Err(dutchman_print::backend::Error::Refused(message))
            if message.contains("slicer.definition")
    ));
    let estimate = backend
        .prepare("cura", &input, "demo", Options::default())
        .await
        .unwrap();
    assert_eq!(estimate.seconds, Some(123));
    assert_eq!(estimate.filament_mm, Some(450.0));
    assert_eq!(
        backend.job("cura").await.unwrap().estimate.seconds,
        Some(123)
    );
}

#[test]
fn cura_config_errors() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), "cura");
    assert!(Slicer::new(cfg.clone()).err().unwrap().contains("datadir"));
    cfg.datadir = None;
    assert!(Slicer::new(cfg.clone())
        .err()
        .unwrap()
        .contains("definition"));
    cfg.definition = Some(dir.path().join("missing.json"));
    assert!(Slicer::new(cfg.clone())
        .err()
        .unwrap()
        .contains("existing files"));
    let file = dir.path().join("definition.json");
    std::fs::write(&file, "{}").unwrap();
    cfg.definition = Some(file.clone());
    cfg.settings = vec![file; 33];
    assert!(Slicer::new(cfg.clone()).err().unwrap().contains("32"));
    cfg.settings.clear();
    cfg.timeout_seconds = 0;
    assert!(Slicer::new(cfg.clone())
        .err()
        .unwrap()
        .contains("timeout_seconds"));
    cfg.timeout_seconds = 10;
    cfg.kind = "prusaslicer".into();
    assert!(Slicer::new(cfg)
        .err()
        .unwrap()
        .contains("only with kind cura"));
}

#[tokio::test]
async fn missing_truncated_and_oversized_outputs_are_bounded() {
    for (mode, kind, message) in [
        (
            "nothing",
            "prusaslicer",
            "Cannot read or save slicer output: ",
        ),
        (
            "truncated",
            "orcaslicer",
            "Cannot read or save slicer 3MF: ",
        ),
        ("oversized", "prusaslicer", "Slicer G-code exceeds 512 MiB."),
        ("flood", "prusaslicer", "Slicer failed ("),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = input(&dir);
        expected(&dir, kind);
        std::fs::write(dir.join("mode"), mode).unwrap();
        let slicer = Slicer::new(config(&dir, kind)).unwrap();
        let p = printer();
        let opts = options();
        let error = tokio::time::timeout(
            Duration::from_secs(30),
            slicer.prepare(&input, &p, &opts, OutputKind::Gcode),
        )
        .await
        .unwrap()
        .err()
        .unwrap();
        assert!(error.starts_with(message), "{mode}: {error}");
        assert!(error.len() < 17000, "{mode}");
        if mode == "flood" {
            assert!(error.contains(". Check its profiles."), "{error}");
            assert!(error.contains("last stdout") && error.contains("last stderr"));
        }
        assert!(!dir.join("preview.png").exists());
        std::fs::write(dir.join("mode"), "").unwrap();
        assert!(slicer
            .prepare(&input, &p, &opts, OutputKind::Gcode)
            .await
            .is_ok());
    }
}

/// PrusaSlicer 2.9.8 exits with 0 and writes no file for a model outside the bed.
#[cfg(unix)]
#[tokio::test]
async fn a_slicer_that_writes_nothing_is_quoted_with_the_next_step() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    let script = dir.join("silent-slicer");
    write_script(
        &script,
        "#!/bin/sh\necho 'All objects are outside of the print volume.'\n",
    );
    let mut cfg = config(&dir, "prusaslicer");
    cfg.path = Some(script);
    let error = Slicer::new(cfg)
        .unwrap()
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    assert_eq!(
        error,
        "Cannot read or save slicer output: the slicer wrote no G-code. The model does not fit on the bed of the printer preset. Make it smaller, move it onto the bed in the slicer, or choose a larger printer.\nstdout:\nAll objects are outside of the print volume.\nstderr:\n"
    );
}

/// A job folder with a 3MF of two parts, as a CAD program or as a slicer saves it, and what the
/// fake slicer answers: a 180 mm bed, two parts, and G-code that prints `printed` of them.
fn two_parts(dir: &Path, project: bool, printed: usize) -> PathBuf {
    use std::io::Write as _;
    let path = dir.join("input.3mf");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let settings = project.then_some("Metadata/Slic3r_PE_model.config");
    for name in ["3D/3dmodel.model", "Metadata/thumbnail.png"]
        .into_iter()
        .chain(settings)
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<model/>").unwrap();
    }
    zip.finish().unwrap();
    let block = "[input.3mf]\nsize_x = 20.000000\nnumber_of_parts =  1\n";
    std::fs::write(dir.join("info"), block.repeat(2)).unwrap();
    std::fs::write(
        dir.join("settings"),
        "bed_shape = 0x0,180x0,180x180,0x180\n",
    )
    .unwrap();
    let objects: Vec<_> = (0..printed)
        .map(|n| serde_json::json!({"name":n,"polygon":[]}))
        .collect();
    let list = serde_json::json!({ "objects": objects });
    std::fs::write(
        dir.join("output.gcode"),
        format!(";LAYER_CHANGE\nG1 X1\n;LAYER_CHANGE\nG1 X2\n; objects_info = {list}\n"),
    )
    .unwrap();
    expected(dir, "prusaslicer");
    if !project {
        let file = dir.join("expected.json");
        let mut args: Vec<String> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        args.insert(args.len() - 1, "--center=90.00,90.00".into());
        std::fs::write(file, serde_json::to_vec(&args).unwrap()).unwrap();
    }
    path
}

/// PrusaSlicer 2.9.8 leaves out a part that is off the bed and reports success.
#[tokio::test]
async fn a_cad_model_is_centered_and_never_loses_a_part_silently() {
    for printed in [2, 1, 0] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = two_parts(&dir, false, printed);
        let result = Slicer::new(config(&dir, "prusaslicer"))
            .unwrap()
            .prepare(&input, &printer(), &options(), OutputKind::Gcode)
            .await;
        if printed == 2 {
            let prepared = result.unwrap();
            assert_eq!(
                prepared.estimate.note.as_deref(),
                Some("The model was put in the middle of the bed.")
            );
            // PrusaSlicer writes no layer count, so its layer changes are counted.
            assert_eq!(prepared.estimate.layers, Some(2));
        } else {
            let error = result.err().unwrap();
            let expected = format!(
                "PrusaSlicer left out {} of 2 parts. Some parts may not fit on the bed",
                2 - printed
            );
            assert!(error.starts_with(&expected), "{error}");
        }
        // The question used this job's presets, and its settings file is gone.
        let asked: Vec<String> =
            serde_json::from_slice(&std::fs::read(dir.join("asked.json")).unwrap()).unwrap();
        for arg in [
            "--printer-profile=Machine",
            "--print-profile=Fine ; profile",
        ] {
            assert!(asked.iter().any(|a| a == arg), "{asked:?}");
        }
        assert!(!asked.iter().any(|a| a == "--export-gcode"), "{asked:?}");
        assert!(!dir.join("slicer-settings.ini").exists());
    }
}

/// A person placed the parts of a slicer's project, perhaps one off the bed on purpose.
#[tokio::test]
async fn a_slicer_project_keeps_its_places_and_names_parts_off_the_bed() {
    for printed in [2, 1] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = two_parts(&dir, true, printed);
        let prepared = Slicer::new(config(&dir, "prusaslicer"))
            .unwrap()
            .prepare(&input, &printer(), &options(), OutputKind::Gcode)
            .await
            .unwrap();
        let note = (printed == 1).then_some(
            "PrusaSlicer left out 1 of 2 parts, perhaps because it is not on the bed in this project. Only the other part is printed.",
        );
        assert_eq!(prepared.estimate.note.as_deref(), note);
    }
}

/// If PrusaSlicer does not say how many parts there are, a CAD model is not sliced at all.
#[tokio::test]
async fn no_answer_about_the_parts_is_refused_or_noted() {
    for project in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = two_parts(&dir, project, 2);
        std::fs::write(dir.join("mode"), "info-fails").unwrap();
        let result = Slicer::new(config(&dir, "prusaslicer"))
            .unwrap()
            .prepare(&input, &printer(), &options(), OutputKind::Gcode)
            .await;
        if project {
            assert_eq!(
                result.unwrap().estimate.note.as_deref(),
                Some("Print could not check that every part of the model is in the sliced file.")
            );
        } else {
            let error = result.err().unwrap();
            assert!(error.starts_with("Slicer failed (exit"), "{error}");
            assert!(!dir.join("sliced.gcode").exists());
        }
    }
}

/// OrcaSlicer 2.0.0 leaves out a part that fits on no plate and reports success.
#[tokio::test]
async fn orca_never_loses_a_part_silently() {
    const ITEMS: &str =
        "<item objectid=\"2\" printable=\"1\"/><item objectid=\"4\" printable=\"1\"/>";
    const OFF: &str =
        "<item objectid=\"2\" printable=\"1\"/><item objectid=\"4\" printable=\"0\"/>";
    for (build, project, lost) in [
        (ITEMS, false, true),
        (ITEMS, true, true),
        (OFF, false, false),
        (OFF, true, false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = two_parts(&dir, project, 2);
        expected(&dir, "orcaslicer");
        // One part is on a plate.
        std::fs::write(dir.join("build"), build).unwrap();
        let result = Slicer::new(config(&dir, "orcaslicer"))
            .unwrap()
            .prepare(&input, &printer(), &options(), OutputKind::ThreeMf)
            .await;
        if lost && !project {
            let error = result.err().unwrap();
            assert!(
                error.starts_with("OrcaSlicer left out 1 of 2 parts. "),
                "{error}"
            );
        } else {
            let note = result.unwrap().estimate.note.unwrap_or_default();
            let lost = lost.then_some("OrcaSlicer left out 1 of 2 parts, perhaps because it is not on the bed in this project. Only the other part is printed.");
            assert_eq!(note, lost.unwrap_or_default());
        }
    }
}

/// Writes an executable script from a child process, so no other test thread can hold it open
/// for writing when it is run.
#[cfg(unix)]
fn write_script(path: &Path, text: &str) {
    use std::io::Write as _;
    let mut writer = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}

#[cfg(unix)]
#[tokio::test]
async fn non_executable_and_signal_exit_name_the_next_step() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    let script = dir.join("fake-slicer");
    write_script(&script, "#!/bin/sh\nkill -TERM $$\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut cfg = config(&dir, "prusaslicer");
    cfg.path = Some(script.clone());
    let error = Slicer::new(cfg.clone()).err().unwrap();
    assert_eq!(
        error,
        "Cannot find prusaslicer. Install it separately and set slicer.path to its executable."
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = Slicer::new(cfg)
        .unwrap()
        .prepare(&input, &printer(), &options(), OutputKind::Gcode)
        .await
        .err()
        .unwrap();
    assert!(error.starts_with("Slicer failed (signal: 15"), "{error}");
    assert!(
        error.ends_with("). Check its profiles.\nstdout:\n\nstderr:\n"),
        "{error}"
    );
}

#[tokio::test]
async fn stop_on_another_printer_answers_while_slicing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    expected(&dir, "prusaslicer");
    std::fs::write(dir.join("mode"), "sleep").unwrap();
    let mut cfg = config(&dir, "prusaslicer");
    cfg.timeout_seconds = 30;
    let mut other = printer();
    other.id = "other".into();
    other.external_job = Some("Part".into());
    let backend = Arc::new(
        dutchman_print::simulated::Simulated::new(
            dutchman_print::config::Config {
                cost: None,

                history: Default::default(),
                access: Vec::new(),
                backend: dutchman_print::config::Backend {
                    kind: "simulated".into(),
                    slice: true,
                },
                slicer: Some(cfg),
                slicers: Default::default(),
                mqtt: None,
                messages: Vec::new(),
                notify: None,
                folders: Vec::new(),
                slicer_upload: Default::default(),
                printers: vec![printer(), other],
                server: Default::default(),
                projects: Default::default(),
            },
            Arc::new(dutchman_print::simulated::SystemClock::default()),
        )
        .unwrap(),
    );
    let preparing = backend.clone();
    let handle = tokio::spawn(async move {
        preparing
            .prepare("pending", &input, "demo", options())
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !dir.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        backend.stop("other", "external", "Part", None),
    )
    .await
    .unwrap()
    .unwrap();
    // The fake slicer takes 3 seconds, so Stop did not wait for it.
    assert!(!handle.is_finished());
    handle.await.unwrap().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn inherited_child_pipes_do_not_extend_the_time_limit() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let input = input(&dir);
    let script = dir.join("fake-slicer");
    // A bounded descendant holds both diagnostic pipes after its parent exits.
    // It terminates itself so a failing test cannot leave an endless process.
    write_script(&script, "#!/bin/sh\nsleep 20 &\nexit 0\n");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut cfg = config(&dir, "prusaslicer");
    cfg.path = Some(script);
    cfg.timeout_seconds = 1;
    let slicer = Slicer::new(cfg).unwrap();
    let p = printer();
    let opts = options();
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        slicer.prepare(&input, &p, &opts, OutputKind::Gcode),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert_eq!(error, "Slicer timed out after 1 seconds. Check profiles or set slicer.timeout_seconds.\nstdout:\n\nstderr:\n");
}

#[tokio::test]
async fn odd_metadata_names_never_become_slicer_arguments_or_paths() {
    for name in [
        "two words",
        "quote\" '",
        "🛠",
        "مرحبا",
        "first\nsecond",
        "--leading",
        ".",
        "..",
        "CON",
        "NUL",
        &"x".repeat(255),
    ] {
        for kind in ["prusaslicer", "orcaslicer"] {
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path().canonicalize().unwrap();
            let source = input(&dir);
            expected(&dir, kind);
            let mut options = options();
            options.name = Some(name.into());
            let mut printer = printer();
            printer.name = name.into();
            let prepared = Slicer::new(config(&dir, kind))
                .unwrap()
                .prepare(&source, &printer, &options, OutputKind::Gcode)
                .await
                .unwrap();
            assert!(prepared.path.starts_with(&dir));
            assert!(prepared.path.is_file());
            assert!(dir.join("started").is_file());
        }
    }
}

#[tokio::test]
async fn odd_estimates_do_not_block_prepare_or_stop() {
    struct FixedClock;
    impl dutchman_print::simulated::Clock for FixedClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
    }
    for value in ["0s", "31d", "-1s", "NaN", "unknown", "1:02:03"] {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let input = input(&dir);
        expected(&dir, "prusaslicer");
        std::fs::write(dir.join("output.gcode"), format!(
            "; estimated printing time (normal mode) = {value}\n; filament used [mm] = NaN\n; filament used [g] = -1\nG1 X0\n"
        )).unwrap();
        let cfg = dutchman_print::config::Config {
            cost: None,

            history: Default::default(),
            access: Vec::new(),
            backend: dutchman_print::config::Backend {
                kind: "simulated".into(),
                slice: true,
            },
            slicer: Some(config(&dir, "prusaslicer")),
            slicers: Default::default(),
            mqtt: None,
            messages: Vec::new(),
            notify: None,
            folders: Vec::new(),
            slicer_upload: Default::default(),
            printers: vec![printer()],
            server: Default::default(),
            projects: Default::default(),
        };
        let backend = dutchman_print::simulated::Simulated::new(cfg, Arc::new(FixedClock)).unwrap();
        let estimate = backend
            .prepare("odd", &input, "demo", options())
            .await
            .unwrap();
        assert_eq!(
            estimate.seconds,
            match value {
                "0s" => Some(0),
                "31d" => Some(2_678_400),
                _ => None,
            }
        );
        assert!(estimate.filament_mm.is_none() && estimate.filament_g.is_none());
        let job = backend.start("odd").await.unwrap();
        backend
            .stop("demo", &job.id, &job.name, None)
            .await
            .unwrap();
        assert_eq!(
            backend.job("odd").await.unwrap().state,
            dutchman_print::backend::JobState::Cancelled
        );
    }
}
