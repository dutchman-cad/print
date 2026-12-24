//! STL uploads, checks and slicing with fake slicers only. No printer is contacted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use dutchman_print::backend::Options;
use dutchman_print::config::Printer;
use dutchman_print::slicer::{Config, OutputKind, Slicer};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NOTE: &str = "STL files have no units or print settings: millimetres are assumed, and all settings come from the slicer presets.";
const SLICING_OFF: &str = "STL files need a slicer. Set backend.slice = true and a slicer in the configuration, or choose a .3mf file.";
const NOT_FINITE: &str =
    "The STL has a coordinate that is not a finite number. Repair the model and export it again.";
const LENGTH: &str = "The STL triangle count does not match the file length. The file is cut short, damaged, or not an STL; export it again.";

fn binary_with(header: &str, last: f32) -> Vec<u8> {
    let mut bytes = header.as_bytes().to_vec();
    bytes.resize(80, b' ');
    bytes.extend(1u32.to_le_bytes());
    for number in [0., 0., 1., 0., 0., 0., 10., 0., 0., 0., 10., last] {
        bytes.extend(f32::to_le_bytes(number));
    }
    bytes.extend([0, 0]);
    bytes
}
fn binary() -> Vec<u8> {
    binary_with("exported", 0.)
}
fn text() -> Vec<u8> {
    b"solid part\nfacet normal 0 0 1\n outer loop\n  vertex 0 0 0\n  vertex 10 0 0\n  vertex 0 10 0\n endloop\nendfacet\nendsolid part\n".to_vec()
}
fn archive() -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap().into_inner()
}

fn printer() -> Printer {
    Printer {
        id: "demo".into(),
        name: "Demo".into(),
        model: "Example".into(),
        printer_profile: Some("Machine".into()),
        print_profile: Some("Draft".into()),
        filament_profile: Some("PLA".into()),
        ..Default::default()
    }
}

/// A slicer of this kind with its exact arguments saved for the fake slicer to check.
fn slicer(dir: &Path, kind: &str) -> Slicer {
    let presets = dir.join("presets");
    let input = dir.join("input.stl").display().to_string();
    let gcode = dir.join("sliced.gcode").display().to_string();
    let mut config = Config {
        kind: kind.into(),
        path: Some(PathBuf::from(env!("CARGO_BIN_EXE_dutchman-fake-slicer"))),
        datadir: Some(presets.clone()),
        definition: None,
        settings: Vec::new(),
        timeout_seconds: 30,
    };
    let args = match kind {
        "prusaslicer" => vec![
            format!("--datadir={}", presets.display()),
            "--export-gcode".into(),
            "--no-binary-gcode".into(),
            format!("--output={gcode}"),
            "--printer-profile=Machine".into(),
            "--print-profile=Draft".into(),
            "--material-profile=PLA".into(),
            input,
        ],
        "orcaslicer" => {
            let [machine, process, filament] = [
                ("machine", "Machine"),
                ("process", "Draft"),
                ("filament", "PLA"),
            ]
            .map(|(category, name)| {
                let folder = presets.join("user/default").join(category);
                std::fs::create_dir_all(&folder).unwrap();
                let path = folder.join("preset.json");
                std::fs::write(&path, serde_json::json!({ "name": name }).to_string()).unwrap();
                path.display().to_string()
            });
            vec![
                format!("--datadir={}", presets.display()),
                format!("--load-filaments={filament}"),
                format!("--load-settings={machine};{process}"),
                "--slice=0".into(),
                "--export-3mf=sliced.3mf".into(),
                format!("--outputdir={}", dir.display()),
                input,
            ]
        }
        _ => {
            let definition = dir.join("machine.json");
            std::fs::write(&definition, "{}").unwrap();
            config.datadir = None;
            config.definition = Some(definition.clone());
            vec![
                "slice".into(),
                "-j".into(),
                definition.display().to_string(),
                "-o".into(),
                gcode,
                "-l".into(),
                input,
            ]
        }
    };
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_vec(&args).unwrap(),
    )
    .unwrap();
    Slicer::new(config).unwrap()
}
fn printer_for(kind: &str) -> Printer {
    let mut printer = printer();
    if kind == "cura" {
        printer.printer_profile = None;
        printer.print_profile = None;
        printer.filament_profile = None;
    }
    printer
}

#[tokio::test]
async fn each_slicer_receives_the_stl_and_the_job_states_what_was_assumed() {
    for kind in ["prusaslicer", "orcaslicer", "cura"] {
        for bytes in [binary(), text()] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().canonicalize().unwrap();
            let input = dir.join("input.stl");
            std::fs::write(&input, &bytes).unwrap();
            let prepared = slicer(&dir, kind)
                .prepare(
                    &input,
                    &printer_for(kind),
                    &Options::default(),
                    OutputKind::Gcode,
                )
                .await
                .unwrap();
            assert_eq!(prepared.path, dir.join("sliced.gcode"), "{kind}");
            assert_eq!(prepared.estimate.note.as_deref(), Some(NOTE), "{kind}");
            assert!(prepared.estimate.preview.is_some(), "{kind}");
            assert_eq!(std::fs::read(&input).unwrap(), bytes);
        }
    }
}

#[tokio::test]
async fn only_orca_can_package_an_stl_as_a_sliced_3mf() {
    for kind in ["prusaslicer", "orcaslicer", "cura"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = dir.join("input.stl");
        std::fs::write(&input, binary()).unwrap();
        let result = slicer(&dir, kind)
            .prepare(
                &input,
                &printer_for(kind),
                &Options::default(),
                OutputKind::ThreeMf,
            )
            .await;
        if kind == "orcaslicer" {
            let path = result.unwrap().path;
            let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
            assert!(zip.by_name("Metadata/plate_1.gcode").is_ok());
        } else {
            assert_eq!(result.err().unwrap(), format!("Making a sliced 3MF from an STL is not supported yet with {kind}. Choose a .3mf file or use orcaslicer."));
            assert!(!dir.join("started").exists());
        }
    }
}

#[tokio::test]
async fn missing_presets_are_named_before_slicing_and_a_job_can_supply_them() {
    for kind in ["prusaslicer", "orcaslicer"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let input = dir.join("input.stl");
        std::fs::write(&input, binary()).unwrap();
        let slicer = slicer(&dir, kind);
        let mut printer = printer();
        printer.print_profile = None;
        printer.filament_profile = None;
        let error = slicer
            .prepare(&input, &printer, &Options::default(), OutputKind::Gcode)
            .await
            .err()
            .unwrap();
        assert_eq!(error, "An STL has no print settings, and this printer has no print_profile, filament_profile. Set it in the configuration or for this job, or choose a .3mf file.");
        assert!(!dir.join("started").exists());
        let options = Options {
            print_profile: Some("Draft".into()),
            filament_profile: Some("PLA".into()),
            ..Default::default()
        };
        slicer
            .prepare(&input, &printer, &options, OutputKind::Gcode)
            .await
            .unwrap();
        assert!(dir.join("started").exists());
    }
}

/// A configuration whose printers slice with the fake slicer.
fn config_text(slice: bool) -> String {
    let slicing = if slice {
        format!(
            "slice = true\n[slicer]\nkind = 'prusaslicer'\npath = {}\n",
            serde_json::to_string(env!("CARGO_BIN_EXE_dutchman-fake-slicer")).unwrap()
        )
    } else {
        String::new()
    };
    let presets = "printer_profile = 'Machine'\nprint_profile = 'Draft'\n";
    format!("[backend]\nkind = 'simulated'\n{slicing}[[printers]]\nid = 'demo'\nname = 'Demo'\nmodel = 'Example'\n{presets}filament_profile = 'PLA'\n[[printers]]\nid = 'bare'\nname = 'Bare'\nmodel = 'Example'\n{presets}")
}
fn cli(root: &Path, slice: bool, args: &[&str]) -> Output {
    let config = root.join("config.toml");
    std::fs::write(&config, config_text(slice)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(root.join("data"))
        .args(args)
        .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn command_line_prepares_both_stl_kinds_and_shows_the_note() {
    for (name, bytes) in [
        ("binary.stl", binary()),
        ("solid.STL", binary_with("solid part", 0.)),
        ("text.stl", text()),
    ] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        let file = file.to_str().unwrap();
        let out = cli(
            root.path(),
            true,
            &["print", file, "--printer", "demo", "--json"],
        );
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        let job: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(job["name"], name);
        assert_eq!(job["estimate"]["note"], NOTE);
        // Without a terminal the start question is refused, after the estimate and note.
        let out = cli(root.path(), true, &["print", file, "--printer", "demo"]);
        assert!(stderr(&out).contains(&format!("\n{NOTE}\n")), "{name}");
        let out = cli(root.path(), true, &["check", "demo", "--prepare", file]);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains(NOTE));
    }
}

#[test]
fn command_line_refuses_bad_stl_files_without_slicing() {
    let mut cut = binary();
    cut.pop();
    for (name, bytes, slice, printer, message) in [
        ("part.stl", binary(), false, "demo", SLICING_OFF),
        ("part.stl", cut, true, "demo", LENGTH),
        (
            "part.stl",
            binary_with("solid", f32::NAN),
            true,
            "demo",
            NOT_FINITE,
        ),
        (
            "part.stl",
            archive(),
            true,
            "demo",
            "This is a zip file, not an STL. If it is a 3MF, name it .3mf, or send it as model/3mf.",
        ),
        (
            "part.3mf",
            text(),
            true,
            "demo",
            "This is an STL, not a 3MF. Name it .stl, or send it as model/stl.",
        ),
        (
            "part.obj",
            binary(),
            true,
            "demo",
            "Choose a .3mf, .stl, .gcode, or .bgcode file.",
        ),
        (
            "part.stl",
            binary(),
            true,
            "bare",
            "An STL has no print settings, and this printer has no filament_profile. Set it in the configuration or for this job, or choose a .3mf file.",
        ),
        (
            "part.stl",
            binary(),
            true,
            "missing",
            "Printer or job not found. Check its id.",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        let out = cli(
            root.path(),
            slice,
            &[
                "print",
                file.to_str().unwrap(),
                "--printer",
                printer,
                "--json",
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(stderr(&out), format!("dutchman-print: {message}\n"));
        assert!(no_job_folders(&root.path().join("data")));
    }
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("large.stl");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(dutchman_print::StorageConfig::default().max_upload + 1)
        .unwrap();
    let out = cli(
        root.path(),
        true,
        &["print", file.to_str().unwrap(), "--printer", "demo"],
    );
    assert_eq!(stderr(&out), "dutchman-print: The STL file is too big.\n");
}
fn no_job_folders(data: &Path) -> bool {
    std::fs::read_dir(data)
        .unwrap()
        .all(|entry| !entry.unwrap().file_type().unwrap().is_dir())
}

// The service slices in a folder with a random name, so its slicer is a script that needs no
// saved arguments.
#[cfg(unix)]
mod service {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use axum::Router;
    use http_body_util::BodyExt as _;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    const SCRIPT: &str = r#"#!/bin/sh
for arg in "$@"; do
  case "$arg" in --output=*) out="${arg#--output=}" ;; esac
  last="$arg"
done
[ "${last##*/}" = input.stl ] && [ -f "$last" ] || exit 3
printf '; estimated printing time (normal mode) = 1m\nG1 X0\n' > "$out"
"#;

    /// Written by a child process, so no other test thread can hold it open for writing when
    /// it is run.
    fn write_script(path: &Path) {
        use std::io::Write as _;
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(SCRIPT.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
    }

    fn app(root: &Path, slice: bool, max_upload: u64) -> Router {
        let script = root.join("slicer");
        write_script(&script);
        let mut config: dutchman_print::config::Config =
            toml::from_str(&config_text(slice)).unwrap();
        if let Some(slicer) = config.slicer.as_mut() {
            slicer.path = Some(script);
        }
        let mut other = config.printers[0].clone();
        other.id = "other".into();
        other.name = "Other".into();
        config.printers.push(other);
        let backend = dutchman_print::simulated::Simulated::new(
            config,
            Arc::new(dutchman_print::simulated::SystemClock::default()),
        )
        .unwrap();
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = root.join("data");
        settings.storage.min_free = 0;
        settings.storage.max_upload = max_upload;
        std::fs::create_dir(&settings.storage.data_dir).unwrap();
        dutchman_print::router(Arc::new(backend), settings)
    }
    fn raw(content_type: &str, printer: &str, bytes: Vec<u8>) -> Request<Body> {
        Request::post(format!("/api/v1/jobs?printer={printer}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(bytes))
            .unwrap()
    }
    fn form(name: &str, printer: &str, bytes: &[u8]) -> Request<Body> {
        let mut body = format!(
            "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n"
        )
        .into_bytes();
        body.extend(bytes);
        body.extend(
            format!("\r\n--b\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\n{printer}\r\n--b--\r\n")
                .bytes(),
        );
        Request::post("/api/v1/jobs")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(body))
            .unwrap()
    }
    fn post(path: &str, value: &Value) -> Request<Body> {
        Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .unwrap()
    }
    async fn reply(app: &Router, request: Request<Body>, status: u16) -> Value {
        let response = app.clone().oneshot(request).await.unwrap();
        let actual = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap_or_default()
    }
    async fn clear(app: &Router, printer: &str) {
        let challenge = reply(
            app,
            post(
                "/api/v1/confirmations",
                &json!({"action":"clear","printer":printer}),
            ),
            201,
        )
        .await;
        let request = Request::post(format!(
            "/api/v1/printers/{printer}/clear?confirmation={}",
            challenge["id"].as_str().unwrap()
        ))
        .header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(Body::empty())
        .unwrap();
        reply(app, request, 204).await;
    }

    #[tokio::test]
    async fn both_upload_forms_prepare_both_stl_kinds() {
        let root = tempfile::tempdir().unwrap();
        let app = app(root.path(), true, 1 << 20);
        let long = format!("{}.stl", "a".repeat(296));
        let short = format!("{}.stl", "a".repeat(196));
        for bytes in [binary(), binary_with("solid part", 0.), text()] {
            for (request, name) in [
                (raw("model/stl", "demo", bytes.clone()), "input.stl"),
                (form("part.stl", "demo", &bytes), "part.stl"),
                (form("PART.STL", "demo", &bytes), "PART.STL"),
                (form(&long, "demo", &bytes), short.as_str()),
            ] {
                let job = reply(&app, request, 201).await;
                assert_eq!(job["name"], name);
                assert_eq!(job["state"], "ready");
                assert_eq!(job["estimate"], json!({"seconds":60,"note":NOTE}));
                let folder = root.path().join("data").join(job["id"].as_str().unwrap());
                assert_eq!(std::fs::read(folder.join("input.stl")).unwrap(), bytes);
                assert!(!folder.join("input.3mf").exists());
                assert!(!folder.join("check").exists());
            }
        }
    }

    #[tokio::test]
    async fn bad_uploads_name_the_problem_and_leave_no_files() {
        let mut cut = binary();
        cut.pop();
        let is_zip =
            "This is a zip file, not an STL. If it is a 3MF, name it .3mf, or send it as model/3mf.";
        let is_stl = "This is an STL, not a 3MF. Name it .stl, or send it as model/stl.";
        for (request, slice, status, message) in [
            (raw("model/stl", "demo", cut.clone()), true, 400, LENGTH),
            (form("part.stl", "demo", &cut), true, 400, LENGTH),
            (raw("model/stl", "demo", binary_with("solid", f32::NAN)), true, 400, NOT_FINITE),
            (raw("model/stl", "demo", archive()), true, 400, is_zip),
            (form("part.stl", "demo", &archive()), true, 400, is_zip),
            (raw("model/3mf", "demo", text()), true, 400, is_stl),
            (form("part.3mf", "demo", &binary()), true, 400, is_stl),
            (raw("model/3mf", "demo", b"not a zip".to_vec()), true, 400, "Choose a 3MF zip file."),
            (form("part.obj", "demo", &binary()), true, 400, "Choose one .3mf, .stl, .gcode, or .bgcode file."),
            (raw("model/stl", "demo", vec![0; 1025]), true, 413, "The upload is too big. Choose a smaller STL file."),
            (form("part.stl", "demo", &[0; 1025]), true, 413, "The upload is too big. Choose a smaller STL file."),
            (raw("model/stl", "demo", binary()), false, 409, SLICING_OFF),
            (form("part.stl", "demo", &binary()), false, 409, SLICING_OFF),
            (raw("model/stl", "bare", binary()), true, 409, "An STL has no print settings, and this printer has no filament_profile. Set it in the configuration or for this job, or choose a .3mf file."),
            (raw("model/stl", "missing", binary()), true, 404, "Printer or job not found. Check its id."),
        ] {
            let root = tempfile::tempdir().unwrap();
            let app = app(root.path(), slice, 1024);
            assert_eq!(reply(&app, request, status).await, json!({"error":message}));
            assert!(no_job_folders(&root.path().join("data")), "{message}");
        }
    }

    #[tokio::test]
    async fn queued_stl_is_prepared_again_for_another_printer_and_the_start_question_says_so() {
        let root = tempfile::tempdir().unwrap();
        let app = app(root.path(), true, 1 << 20);
        let job = reply(&app, form("part.stl", "demo", &text()), 201).await;
        // Only the other printer has a cleared bed.
        clear(&app, "other").await;
        let entry = reply(
            &app,
            post("/api/v1/queue", &json!({"job":job["id"],"target":"any"})),
            201,
        )
        .await;
        let challenge = reply(
            &app,
            post(
                &format!(
                    "/api/v1/queue/{}/confirmations",
                    entry["id"].as_str().unwrap()
                ),
                &json!({"printer":"other"}),
            ),
            201,
        )
        .await;
        let summary = challenge["summary"].as_str().unwrap();
        assert!(
            summary.starts_with("Start printing 'part.stl' on Other ("),
            "{summary}"
        );
        assert!(summary.ends_with(&format!(")? {NOTE}")), "{summary}");
        let copies = std::fs::read_dir(root.path().join("data"))
            .unwrap()
            .filter(|entry| {
                std::fs::read(entry.as_ref().unwrap().path().join("input.stl"))
                    .is_ok_and(|bytes| bytes == text())
            })
            .count();
        assert_eq!(copies, 2);
    }
}
