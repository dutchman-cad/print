//! Files that are already sliced: uploads, the command line and the queue, with simulated
//! printers only. Each real printer kind's own tests cover its Start and Stop.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{body::Body, http::Request, Router};
use dutchman_print::backend::{Backend as _, Options};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use tower::ServiceExt as _;

const GCODE: &str = "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\nG1 X0\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";
const NOTE: &str = "This file was sliced elsewhere. Print did not choose its settings and has not compared it with this printer's build volume or material. The file names the printer model \"Example MK9\", which matches this printer.";
const PRESETS: &str = "This file is already sliced, so slicer presets do not apply to it. Leave out the printer, print, and filament profiles, or choose a .3mf or .stl model.";
const NOT_TEXT: &str = "This is not text G-code. Binary G-code (.bgcode) is not supported yet, because Print cannot read its commands to check them. In PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";
const NAMED_TEXT: &str = "This is not text G-code. It is binary G-code (.bgcode). For a PrusaLink printer, name the file .bgcode, or send it as application/x-bgcode. Other printers do not take binary G-code yet: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";
const IS_ZIP: &str =
    "This is a zip file, not text G-code. If it is a 3MF, name it .3mf, or send it as model/3mf.";
const IS_STL: &str = "This is an STL, not G-code. Name it .stl, or send it as model/stl.";
const NO_COMMANDS: &str =
    "The file has no G-code commands. Export G-code from your slicer and choose that file.";
const NOT_A_3MF: &str =
    "This is text G-code, not a 3MF. Name it .gcode, or send it as text/x.gcode.";
const NOT_AN_STL: &str =
    "This is text G-code, not an STL. Name it .gcode, or send it as text/x.gcode.";
const NO_SLICER: &str = "This printer has slicer = \"none\", so it only takes files that are already sliced. Choose a sliced text .gcode file (for a PrusaLink printer, also .bgcode; for a Bambu printer, a sliced .gcode.3mf), or turn a slicer on: in the configuration, remove slicer = \"none\" from this printer, give it its three preset names, and add a [slicer] table if there is none. Then restart serve.";
const PLATE_ONLY: &str = "A plate can only be chosen for an already sliced 3MF on a Bambu printer. Leave out the plate number.";
const QUEUE: &str = "This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer.";
const CONFIG: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\nsliced_for=['Example MK9', 'Pr\u{fc}f MK9']\n[[printers]]\nid='twin'\nname='Twin'\nmodel='Example'\nsliced_for=['Example MK9', 'Pr\u{fc}f MK9']\n";
const TEXT_STL: &str = "solid part\nfacet normal 0 0 1\n outer loop\n  vertex 0 0 0\n  vertex 10 0 0\n  vertex 0 10 0\n endloop\nendfacet\nendsolid part\n";

fn archive() -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap().into_inner()
}

/// Contents that do not match their name: name, bytes, refusal.
fn wrong() -> Vec<(&'static str, Vec<u8>, &'static str)> {
    vec![
        ("part.gcode", b"GCDE\x01\0\0\0".to_vec(), NAMED_TEXT),
        ("part.gcode", b"G1 X0\n\0".to_vec(), NOT_TEXT),
        ("part.gcode", archive(), IS_ZIP),
        ("part.gcode", TEXT_STL.into(), IS_STL),
        ("part.gcode", b"Shopping list\n".to_vec(), NO_COMMANDS),
        ("part.gcode", Vec::new(), NO_COMMANDS),
        ("part.3mf", GCODE.into(), NOT_A_3MF),
        ("part.stl", GCODE.into(), NOT_AN_STL),
    ]
}

fn no_job_folders(data: &Path) -> bool {
    std::fs::read_dir(data)
        .unwrap()
        .all(|entry| !entry.unwrap().file_type().unwrap().is_dir())
}

/// An STL is checked for a slicer before its contents, so give the printers one.
fn slicing_config() -> String {
    let presets = "printer_profile='M'\nprint_profile='D'\nfilament_profile='P'\n";
    let printers = CONFIG
        .split_once("[[printers]]")
        .unwrap()
        .1
        .replace("model='Example'\n", &format!("model='Example'\n{presets}"));
    format!(
        "[backend]\nkind='simulated'\nslice=true\n[slicer]\nkind='prusaslicer'\npath={}\n[[printers]]{printers}",
        serde_json::to_string(env!("CARGO_BIN_EXE_dutchman-fake-slicer")).unwrap()
    )
}

fn cli(root: &Path, config: &str, args: &[&str]) -> Output {
    let path = root.join("config.toml");
    std::fs::write(&path, config).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(path)
        .arg("--data-dir")
        .arg(root.join("data"))
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn command_line_prepares_sliced_gcode_with_and_without_a_slicer() {
    let none = CONFIG.replace("model='Example'\n", "model='Example'\nslicer='none'\n");
    for config in [CONFIG, &slicing_config(), &none] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("Part.GCODE");
        std::fs::write(&file, GCODE).unwrap();
        let file = file.to_str().unwrap();
        let args = ["print", file, "--printer", "demo", "--json"];
        let out = cli(root.path(), config, &args);
        assert!(out.status.success(), "{}", stderr(&out));
        let job: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(job["name"], "Part.GCODE");
        assert_eq!(job["state"], "ready");
        assert_eq!(
            job["estimate"],
            json!({"seconds":60,"filament_mm":120.0,"note":NOTE,"sliced":true})
        );
        // Without a terminal the Start question is refused, after the note.
        let out = cli(root.path(), config, &args[..4]);
        assert!(!out.status.success());
        assert!(stderr(&out).contains(&format!("\n{NOTE}\n")));
        let out = cli(root.path(), config, &["check", "demo", "--prepare", file]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains(NOTE));
    }
}

#[test]
fn command_line_refusals_leave_nothing_stored() {
    let refused = |config: &str, name: &str, bytes: &[u8], extra: &[&str], message: &str| {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        let mut args = vec!["print", file.to_str().unwrap(), "--printer", "demo"];
        args.extend(extra);
        let out = cli(root.path(), config, &args);
        assert_eq!(stderr(&out), format!("dutchman-print: {message}\n"));
        assert!(no_job_folders(&root.path().join("data")), "{message}");
    };
    let slicing = slicing_config();
    for (name, bytes, message) in wrong() {
        refused(&slicing, name, &bytes, &["--json"], message);
    }
    for flag in ["--printer-profile", "--print-profile", "--filament-profile"] {
        let extra = [flag, "Draft", "--json"];
        refused(CONFIG, "part.gcode", GCODE.as_bytes(), &extra, PRESETS);
    }
    let none = CONFIG.replace("model='Example'\n", "model='Example'\nslicer='none'\n");
    refused(&none, "part.3mf", &archive(), &["--json"], NO_SLICER);
    let stl = TEXT_STL.as_bytes();
    refused(&none, "part.stl", stl, &["--json"], NO_SLICER);
    let bambu = CONFIG.replace("model='Example'\n", "model='Example'\nkind='bambu'\n");
    refused(&bambu, "part.gcode", GCODE.as_bytes(), &["--json"], "Bambu printers need a sliced 3MF, not G-code. Export the sliced plate as a .gcode.3mf file and choose that.");

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("large.gcode");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(dutchman_print::StorageConfig::default().max_upload + 1)
        .unwrap();
    let args = ["print", file.to_str().unwrap(), "--printer", "demo"];
    let out = cli(root.path(), CONFIG, &args);
    assert_eq!(
        stderr(&out),
        "dutchman-print: The G-code file is too big.\n"
    );
}

#[test]
fn monitoring_only_kinds_refuse_sliced_files() {
    for (kind, extra) in [("elegoo-sdcp", "profile='resin'\n"), ("snapmaker-j1", "")] {
        let config = toml::from_str(&format!("[backend]\nkind='printers'\n[[printers]]\nid='p'\nname='P'\nmodel='M'\nkind='{kind}'\nhost='127.0.0.1'\n{extra}")).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _guard = runtime.enter();
        let printers = dutchman_print::printers::Printers::new(config).unwrap();
        assert!(printers.check_gcode("p", &Options::default()).is_err());
    }
}

fn app(root: &Path, config: &str, max_upload: u64) -> Router {
    let backend = dutchman_print::simulated::Simulated::new(
        toml::from_str(config).unwrap(),
        Arc::new(dutchman_print::simulated::SystemClock::default()),
    )
    .unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = root.to_path_buf();
    settings.storage.min_free = 0;
    settings.storage.max_upload = max_upload;
    dutchman_print::router(Arc::new(backend), settings)
}
fn raw(content_type: &str, query: &str, bytes: Vec<u8>) -> Request<Body> {
    Request::post(format!("/api/v1/jobs?printer=demo{query}"))
        .header("content-type", content_type)
        .body(Body::from(bytes))
        .unwrap()
}
fn form(name: &str, field: &str, bytes: &[u8]) -> Request<Body> {
    let mut body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n"
    )
    .into_bytes();
    body.extend(bytes);
    body.extend(b"\r\n--b\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ndemo\r\n");
    if !field.is_empty() {
        body.extend(
            format!("--b\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\nDraft\r\n")
                .bytes(),
        );
    }
    body.extend(b"--b--\r\n");
    Request::post("/api/v1/jobs")
        .header("content-type", "multipart/form-data; boundary=b")
        .body(Body::from(body))
        .unwrap()
}
async fn reply(app: &Router, request: Request<Body>, status: u16) -> Value {
    let response = app.clone().oneshot(request).await.unwrap();
    let actual = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap_or_default()
}
async fn post(app: &Router, path: &str, body: Value, status: u16) -> Value {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        )
        .body(Body::from(body.to_string()))
        .unwrap();
    reply(app, request, status).await
}

#[tokio::test]
async fn both_upload_forms_take_sliced_gcode() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    let long = format!("{}.gcode", "a".repeat(296));
    let short = format!("{}.gcode", "a".repeat(196));
    for (request, name) in [
        (raw("text/x.gcode", "", GCODE.into()), "input.gcode"),
        (
            raw("text/x.gcode; charset=utf-8", "&name=lid", GCODE.into()),
            "lid",
        ),
        (form("part.gcode", "", GCODE.as_bytes()), "part.gcode"),
        (form(&long, "", GCODE.as_bytes()), &short),
    ] {
        let job = reply(&app, request, 201).await;
        assert_eq!(job["name"], name);
        assert_eq!(job["estimate"]["note"], NOTE);
        assert_eq!(job["estimate"]["sliced"], true);
        let folder = root.path().join(job["id"].as_str().unwrap());
        assert_eq!(
            std::fs::read(folder.join("input.gcode")).unwrap(),
            GCODE.as_bytes()
        );
    }
}

#[tokio::test]
async fn comments_may_hold_text_in_any_language_and_commands_may_not() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    let gcode = GCODE.replace("Example MK9", "Pr\u{fc}f \u{202e}MK9")
        + "; filament_settings_id = \"PLA Wei\u{df} \u{1f525} 210 \u{b0}C\"\n";
    let job = reply(&app, form("part.gcode", "", gcode.as_bytes()), 201).await;
    let note = job["estimate"]["note"].as_str().unwrap();
    assert!(note.contains("\"Pr\u{fc}f MK9\""), "{note}");
    assert!(!note.contains('\u{202e}'), "{note}");
    let folder = root.path().join(job["id"].as_str().unwrap());
    assert_eq!(
        std::fs::read(folder.join("input.gcode")).unwrap(),
        gcode.as_bytes()
    );

    let command = format!("{GCODE}M117 Wei\u{df}\n");
    let request = raw("text/x.gcode", "", command.into_bytes());
    let error = reply(&app, request, 400).await;
    let error = error["error"].as_str().unwrap();
    assert!(error.contains("on line 6, outside a comment"), "{error}");
}

#[tokio::test]
async fn bad_uploads_name_the_problem_and_leave_no_files() {
    let big = "The upload is too big. Choose a smaller G-code file.";
    let slicing = slicing_config();
    let mut cases = vec![
        (raw("text/x.gcode", "", vec![b'G'; 1025]), 413, big),
        (form("part.gcode", "", &[b'G'; 1025]), 413, big),
        (raw("text/x.gcode", "&print_profile=Draft", GCODE.into()), 409, PRESETS),
        (form("part.gcode", "filament_profile", GCODE.as_bytes()), 409, PRESETS),
        (raw("text/plain", "", GCODE.into()), 415, "Send a 3MF body with Content-Type: model/3mf, an STL body with Content-Type: model/stl, sliced G-code with Content-Type: text/x.gcode, binary G-code with Content-Type: application/x-bgcode, or use multipart/form-data."),
    ];
    for (name, bytes, message) in wrong() {
        let content_type = match name {
            "part.gcode" => "text/x.gcode",
            "part.3mf" => "model/3mf",
            _ => "model/stl",
        };
        cases.push((raw(content_type, "", bytes.clone()), 400, message));
        cases.push((form(name, "", &bytes), 400, message));
    }
    for (request, status, message) in cases {
        let root = tempfile::tempdir().unwrap();
        let app = app(root.path(), &slicing, 1024);
        assert_eq!(
            reply(&app, request, status).await,
            json!({ "error": message })
        );
        assert!(no_job_folders(root.path()), "{message}");
    }
}

#[tokio::test]
async fn a_sliced_file_stays_with_its_printer_in_the_queue() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    // Another printer needs a file that names its model.
    let unnamed = GCODE.replace("; printer_model = Example MK9\n", "");
    let job = reply(&app, form("part.gcode", "", unnamed.as_bytes()), 201).await;
    for target in ["any", "twin"] {
        let entry = json!({"job":job["id"],"target":target});
        let error = post(&app, "/api/v1/queue", entry, 409).await;
        assert!(error["error"].as_str().unwrap().starts_with(QUEUE));
    }
    // Even a file that names it stays with its own printer unless the target says otherwise.
    let job = reply(&app, form("part.gcode", "", GCODE.as_bytes()), 201).await;
    let entry = json!({"job":job["id"],"target":"demo","profile":"Draft"});
    let error = post(&app, "/api/v1/queue", entry, 409).await;
    assert!(error["error"].as_str().unwrap().contains("slicer profile"));
    let entry = json!({"job":job["id"],"target":"demo","copies":2});
    let entries = post(&app, "/api/v1/queue", entry, 201).await;
    assert_eq!(entries.as_array().unwrap().len(), 2);

    // The twin matches in every setting and is the only printer with a clear bed.
    let clear = |printer: &'static str| {
        let app = app.clone();
        async move {
            let ask = json!({"action":"clear","printer":printer});
            let asked = post(&app, "/api/v1/confirmations", ask, 201).await;
            let path = format!("/api/v1/printers/{printer}/clear");
            post(&app, &path, json!({"confirmation":asked["id"]}), 204).await;
        }
    };
    clear("twin").await;
    let proposals = || async {
        let request = Request::get("/api/v1/queue/proposals")
            .body(Body::empty())
            .unwrap();
        reply(&app, request, 200).await
    };
    for proposal in proposals().await.as_array().unwrap() {
        assert_eq!(proposal["printer"], Value::Null, "{proposal}");
    }
    let path = format!("/api/v1/queue/{}", entries[1]["id"].as_str().unwrap());
    let ask = json!({"printer":"twin"});
    post(&app, &format!("{path}/confirmations"), ask, 409).await;

    // Each copy needs its own bed check and confirmation.
    for (index, entry) in entries.as_array().unwrap().iter().enumerate() {
        clear("demo").await;
        assert_eq!(proposals().await[0]["printer"], "demo");
        let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
        let ask = json!({"printer":"demo"});
        let asked = post(&app, &format!("{path}/confirmations"), ask, 201).await;
        let summary = asked["summary"].as_str().unwrap();
        assert!(summary.ends_with(&format!(")? {NOTE}")), "{summary}");
        let confirmed = json!({"confirmation":asked["id"]});
        let job = post(&app, &format!("{path}/dispatch"), confirmed.clone(), 200).await;
        assert_eq!(job["state"], "printing", "copy {index}");
        assert_eq!(job["printer"], "demo");
        let ask = json!({"action":"stop","printer":"demo"});
        let asked = post(&app, "/api/v1/confirmations", ask, 201).await;
        let confirmed = json!({"confirmation":asked["id"]});
        post(&app, "/api/v1/printers/demo/stop", confirmed, 200).await;
    }
}

#[tokio::test]
async fn a_sliced_queue_entry_survives_a_restart_with_its_printer() {
    let root = tempfile::tempdir().unwrap();
    let entry = {
        let app = app(root.path(), CONFIG, 1 << 20);
        let job = reply(&app, form("part.gcode", "", GCODE.as_bytes()), 201).await;
        let entry = json!({"job":job["id"],"target":"demo"});
        post(&app, "/api/v1/queue", entry, 201).await
    };
    // An edited queue file cannot send it to another printer either.
    let path = root.path().join("queue.json");
    let saved = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        saved.replace("\"target\":\"demo\"", "\"target\":\"any\""),
    )
    .unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    let ask = json!({"action":"clear","printer":"twin"});
    let asked = post(&app, "/api/v1/confirmations", ask, 201).await;
    let confirmed = json!({"confirmation":asked["id"]});
    post(&app, "/api/v1/printers/twin/clear", confirmed, 204).await;
    let request = Request::get("/api/v1/queue/proposals")
        .body(Body::empty())
        .unwrap();
    let proposals = reply(&app, request, 200).await;
    assert_eq!(proposals[0]["id"], entry["id"]);
    assert_eq!(proposals[0]["printer"], Value::Null);
}

#[test]
fn a_plate_is_refused_for_text_gcode_and_other_printers() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("part.gcode"), GCODE).unwrap();
    std::fs::write(root.path().join("part.3mf"), archive()).unwrap();
    for file in ["part.gcode", "part.3mf"] {
        let path = root.path().join(file);
        let path = path.to_str().unwrap();
        let output = cli(
            root.path(),
            CONFIG,
            &["print", path, "--printer", "demo", "--plate", "2", "--json"],
        );
        assert!(!output.status.success(), "{file}");
        assert!(stderr(&output).contains(PLATE_ONLY), "{}", stderr(&output));
    }
    assert!(no_job_folders(&root.path().join("data")));
}

#[tokio::test]
async fn both_upload_forms_refuse_a_plate_that_cannot_be_chosen() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    for (request, status, message) in [
        (
            raw("text/x.gcode", "&plate=1", GCODE.into()),
            409,
            PLATE_ONLY,
        ),
        (form("part.gcode", "plate", GCODE.as_bytes()), 400, "plate"),
        (raw("model/3mf", "&plate=1", archive()), 409, PLATE_ONLY),
        (
            raw("model/3mf", "&plate=0", archive()),
            400,
            "Use a whole number from 1",
        ),
    ] {
        let error = reply(&app, request, status).await;
        assert!(
            error["error"].as_str().unwrap().contains(message),
            "{error}"
        );
    }
    assert!(no_job_folders(root.path()));
}

/// A made-up binary G-code file: the file header and nothing else that Print reads.
#[path = "helpers/bgcode.rs"]
mod bgcode;

/// A header with no blocks.
const BGCODE: &[u8] = b"GCDE\x01\0\0\0\x01\0";
const CUT: &str = "Print could not check this binary G-code (.bgcode) file: a block it must have is missing; it may be cut short. Slice it again, or export text G-code: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";

#[tokio::test]
async fn unreadable_binary_gcode_is_refused_by_name_and_by_content() {
    for (name, message) in [
        ("part.bgcode", CUT.to_owned()),
        ("Part.BGCODE", CUT.to_owned()),
        ("part.gcode", NAMED_TEXT.to_owned()),
    ] {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(name);
        std::fs::write(&file, BGCODE).unwrap();
        let file = file.to_str().unwrap();
        for args in [
            vec!["print", file, "--printer", "demo", "--json"],
            vec!["check", "demo", "--prepare", file],
        ] {
            let out = cli(root.path(), CONFIG, &args);
            assert!(!out.status.success(), "{name}");
            assert!(stderr(&out).contains(&message), "{}", stderr(&out));
        }
        assert!(no_job_folders(&root.path().join("data")), "{name}");

        let server = tempfile::tempdir().unwrap();
        let app = app(server.path(), CONFIG, 1 << 20);
        let error = reply(&app, form(name, "", BGCODE), 400).await;
        assert_eq!(error, json!({ "error": message }), "{name}");
        assert!(no_job_folders(server.path()), "{name}");
    }
    let server = tempfile::tempdir().unwrap();
    let app = app(server.path(), CONFIG, 1 << 20);
    let error = reply(&app, raw("text/x.gcode", "", BGCODE.into()), 400).await;
    assert_eq!(error, json!({ "error": NAMED_TEXT }));
    assert!(no_job_folders(server.path()));
}

#[test]
fn command_line_prepares_binary_gcode_and_keeps_its_bytes() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("Part.BGCode");
    std::fs::write(&file, bgcode::file(bgcode::COMMANDS)).unwrap();
    let args = [
        "print",
        file.to_str().unwrap(),
        "--printer",
        "demo",
        "--json",
    ];
    let out = cli(root.path(), CONFIG, &args);
    assert!(out.status.success(), "{}", stderr(&out));
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        job["estimate"],
        json!({"seconds":123,"filament_mm":450.0,"note":NOTE,"sliced":true})
    );
}

#[tokio::test]
async fn both_upload_forms_take_binary_gcode_and_it_can_be_queued() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    let bytes = bgcode::file(bgcode::COMMANDS);
    let long = format!("{}.bgcode", "a".repeat(296));
    let short = format!("{}.bgcode", "a".repeat(196));
    let mut jobs = Vec::new();
    for (request, name) in [
        (
            raw("application/x-bgcode", "", bytes.clone()),
            "input.bgcode",
        ),
        (form("part.bgcode", "", &bytes), "part.bgcode"),
        (form(&long, "", &bytes), &short),
    ] {
        let job = reply(&app, request, 201).await;
        assert_eq!(job["name"], name);
        assert_eq!(job["estimate"]["note"], NOTE);
        assert_eq!(job["estimate"]["sliced"], true);
        let folder = root.path().join(job["id"].as_str().unwrap());
        assert_eq!(std::fs::read(folder.join("input.bgcode")).unwrap(), bytes);
        jobs.push(job["id"].clone());
    }
    for (query, status, message) in [
        ("&print_profile=Draft", 409, PRESETS),
        ("&plate=1", 409, PLATE_ONLY),
    ] {
        let request = raw("application/x-bgcode", query, bytes.clone());
        assert_eq!(reply(&app, request, status).await["error"], message);
    }
    // Like text G-code, a file that names its printer may go to an identical one.
    let entry = json!({"job":jobs[0],"target":"any"});
    let entry = post(&app, "/api/v1/queue", entry, 201).await;
    assert_eq!(entry["file_model"], "Example MK9");
    let ask = json!({"action":"clear","printer":"twin"});
    let asked = post(&app, "/api/v1/confirmations", ask, 201).await;
    let body = json!({"confirmation":asked["id"]});
    post(&app, "/api/v1/printers/twin/clear", body, 204).await;
    let request = Request::get("/api/v1/queue/proposals")
        .body(Body::empty())
        .unwrap();
    assert_eq!(reply(&app, request, 200).await[0]["printer"], "twin");
    let entry = json!({"job":jobs[1],"target":"demo","copies":2});
    let entries = post(&app, "/api/v1/queue", entry, 201).await;
    assert_eq!(entries.as_array().unwrap().len(), 2);
}

#[test]
fn queue_add_refuses_unreadable_binary_gcode_before_anything_is_sent() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("part.bgcode");
    std::fs::write(&file, BGCODE).unwrap();
    let file = file.to_str().unwrap();
    // No server is running, so a request would fail with another message.
    let out = cli(
        root.path(),
        CONFIG,
        &["queue", "add", file, "--printer", "demo"],
    );
    assert_eq!(stderr(&out), format!("dutchman-print: {CUT}\n"));
}

#[tokio::test]
async fn binary_gcode_must_name_this_printer_in_every_block() {
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    let file = |printer: &str, slicer: &str| {
        bgcode::container(&[
            bgcode::metadata(bgcode::PRINTER_METADATA, printer),
            bgcode::metadata(bgcode::PRINT_METADATA, bgcode::PRINT),
            bgcode::metadata(bgcode::SLICER_METADATA, slicer),
            bgcode::gcode(bgcode::COMMANDS, bgcode::HEATSHRINK_12, 2),
        ])
    };
    let other = "printer_model=Other XL\nnozzle_diameter=0.4\n";
    for bytes in [
        file(other, bgcode::SLICER),
        file(bgcode::PRINTER, "printer_model=Other XL\n"),
    ] {
        let request = raw("application/x-bgcode", "", bytes);
        let error = reply(&app, request, 409).await;
        let error = error["error"].as_str().unwrap();
        assert!(error.contains("model \"Other XL\""), "{error}");
        assert!(no_job_folders(root.path()));
    }
    // `model` here, and a name in `sliced_for`.
    for name in ["Example", "Example MK9"] {
        let printer = format!("printer_model={name}\nnozzle_diameter=0.4\n");
        let request = raw("application/x-bgcode", "", file(&printer, bgcode::SLICER));
        let job = reply(&app, request, 201).await;
        let note = job["estimate"]["note"].as_str().unwrap();
        let end = format!("\"{name}\", which matches this printer.");
        assert!(note.ends_with(&end), "{note}");
    }
}

/// A QOI picture with every pixel written in full.
fn qoi(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"qoif".to_vec();
    out.extend(width.to_be_bytes());
    out.extend(height.to_be_bytes());
    out.extend([4, 0]);
    for n in 0..width * height {
        out.extend([0xff, (n % 251) as u8, 7, 9, 200]);
    }
    out.extend([0, 0, 0, 0, 0, 0, 0, 1]);
    out
}

#[tokio::test]
async fn qoi_thumbnails_are_served_as_png() {
    use base64::Engine as _;
    let picture = qoi(24, 10);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&picture);
    let mut comments = format!("; thumbnail_QOI begin 24x10 {}\n", encoded.len());
    for line in encoded.as_bytes().chunks(78) {
        comments.push_str(&format!("; {}\n", std::str::from_utf8(line).unwrap()));
    }
    comments.push_str("; thumbnail_QOI end\n");
    let text = format!("{comments}{GCODE}").into_bytes();
    let jpg = String::from_utf8(text.clone())
        .unwrap()
        .replace("thumbnail_QOI", "thumbnail_JPG")
        .into_bytes();
    let binary = |format, data: &[u8]| {
        bgcode::container(&[
            bgcode::metadata(bgcode::PRINTER_METADATA, bgcode::PRINTER),
            bgcode::thumbnail(format, data),
            bgcode::metadata(bgcode::PRINT_METADATA, bgcode::PRINT),
            bgcode::metadata(bgcode::SLICER_METADATA, bgcode::SLICER),
            bgcode::gcode(bgcode::COMMANDS, bgcode::HEATSHRINK_12, 2),
        ])
    };
    let root = tempfile::tempdir().unwrap();
    let app = app(root.path(), CONFIG, 1 << 20);
    for (name, bytes, served) in [
        ("part.gcode", text, true),
        ("part.gcode", jpg, false),
        ("part.bgcode", binary(2, &picture), true),
        ("part.bgcode", binary(2, &picture[..90]), false),
        ("part.bgcode", binary(1, &picture), false),
    ] {
        let job = reply(&app, form(name, "", &bytes), 201).await;
        let id = job["id"].as_str().unwrap();
        let request = Request::get(format!("/api/v1/jobs/{id}/preview.png"))
            .header("host", "127.0.0.1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        if !served {
            assert_eq!(response.status(), 404, "{name}");
            continue;
        }
        assert_eq!(response.status(), 200, "{name}");
        assert_eq!(response.headers()["content-type"], "image/png");
        let png = response.into_body().collect().await.unwrap().to_bytes();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{name}");
        assert_eq!(png[16..24], [0, 0, 0, 24, 0, 0, 0, 10], "{name}");
    }
}
