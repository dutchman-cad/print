//! LAN monitoring uses only this test's loopback broker and synthetic certificates.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/bambu.rs"]
mod fake;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use dutchman_print::{
    backend::{Backend, Options, PrinterState},
    config::Config,
    printers::Printers,
    safety::Safety,
};
use fake::Fake;
use serde_json::json;
use std::sync::{atomic::Ordering, Arc};
use tower::ServiceExt;

async fn api_printer(app: &axum::Router) -> dutchman_print::backend::Printer {
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/printers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    serde_json::from_slice::<Vec<dutchman_print::backend::Printer>>(&body)
        .unwrap()
        .remove(0)
}

async fn machine(
    app: &axum::Router,
    action: &str,
    job: Option<&str>,
) -> Result<serde_json::Value, String> {
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"action":action,"printer":"bambu","job":job}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    if status != StatusCode::CREATED {
        return Err(String::from_utf8_lossy(&body).into());
    }
    let challenge: serde_json::Value = serde_json::from_slice(&body).unwrap();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let path = match job {
        Some(id) => format!("/api/v1/jobs/{id}/{action}"),
        None => format!("/api/v1/printers/bambu/{action}"),
    };
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header("Content-Type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    format!("{:064x}", NEXT.fetch_add(1, Ordering::SeqCst)),
                )
                .body(Body::from(
                    json!({"confirmation":challenge["id"]}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    if !status.is_success() {
        return Err(String::from_utf8_lossy(&body).into());
    }
    Ok(if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_prepare_control_refusals_and_confirmation() {
    let fake = Fake::new().await;
    let temp = tempfile::Builder::new()
        .prefix("bambu job= ")
        .tempdir()
        .unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let config = format!(
        r#"
[backend]
kind = "printers"
[slicer]
kind = "orcaslicer"
path = {:?}
datadir = {:?}
[[printers]]
kind = "bambu"
id = "bambu"
name = "Test Bambu"
model = "Synthetic"
host = "127.0.0.1"
port = {}
serial = "TESTSERIAL"
access_code = "test-access"
cert_sha256 = "{}"
printer_profile = "Machine"
print_profile = "Draft"
filament_profile = "PLA"
"#,
        env!("CARGO_BIN_EXE_dutchman-fake-slicer"),
        dir.join("presets").to_str().unwrap(),
        fake.port,
        dutchman_print::safety::hash(fake.cert.as_ref())
    );
    let config_path = dir.join("config.toml");
    std::fs::write(&config_path, &config).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // Enrollment works before trust is configured and never sends MQTT credentials.
    let enrollment = config
        .lines()
        .filter(|line| !line.starts_with("cert_sha256"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&config_path, &enrollment).unwrap();
    for json in [false, true] {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .arg("--config")
            .arg(&config_path)
            .args(["fingerprint", "bambu"]);
        if json {
            command.arg("--json");
        }
        let result = command.output().await.unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(text.contains(&dutchman_print::safety::hash(fake.cert.as_ref())));
        assert!(text.contains("cert_sha256"));
        assert!(!text.contains("test-access"));
        if json {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(!value["subject"].as_str().unwrap().is_empty());
            assert!(!value["issuer"].as_str().unwrap().is_empty());
            assert!(!value["not_before"].as_str().unwrap().is_empty());
            assert!(!value["not_after"].as_str().unwrap().is_empty());
        }
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), enrollment);
    }
    assert_eq!(fake.connections.load(Ordering::SeqCst), 2);
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    assert_eq!(fake.requests.load(Ordering::SeqCst), 0);
    assert!(Config::load(&config_path).is_err());
    std::fs::write(&config_path, &config).unwrap();
    let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&config_path)
        .arg("--data-dir")
        .arg(dir.join("cli-data"))
        .args(["printers", "--json"])
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let reports: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reports[0]["state"], "idle");
    assert!(!String::from_utf8_lossy(&result.stdout).contains("test-access"));
    Fake::wait(&fake.disconnects, 1).await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 3);

    let backend = Arc::new(Printers::new(toml::from_str::<Config>(&config).unwrap()).unwrap());
    std::fs::create_dir_all(dir.join("api")).unwrap();
    let app = dutchman_print::router(
        backend.clone(),
        dutchman_print::ServerConfig {
            storage: dutchman_print::StorageConfig {
                data_dir: dir.join("api"),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let safety = Safety::new(backend.clone());
    assert_eq!(
        safety.printers().await.unwrap()[0].state,
        PrinterState::Idle
    );
    assert!(machine(&app, "clear", None)
        .await
        .unwrap_err()
        .contains("lan_control"));
    assert!(api_printer(&app).await.controls.is_empty());
    for (category, name) in [
        ("machine", "Machine"),
        ("process", "Draft"),
        ("filament", "PLA"),
    ] {
        let path = dir.join("presets/user/default").join(category);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("preset.json"), json!({"name":name}).to_string()).unwrap();
    }
    std::fs::create_dir(dir.join("nested")).unwrap();
    // Exercise canonicalization on Linux as well, without Windows symlink privileges.
    let alias = temp.path().join("nested").join("..");
    let input = slicer_fixture::input(&alias, |input| {
        let folder = input.parent().unwrap();
        let path_text = |s: &str| folder.join(s).display().to_string();
        vec![
            format!("--datadir={}", path_text("presets")),
            format!(
                "--load-filaments={}",
                path_text("presets/user/default/filament/preset.json")
            ),
            format!(
                "--load-settings={};{}",
                path_text("presets/user/default/machine/preset.json"),
                path_text("presets/user/default/process/preset.json")
            ),
            "--slice=0".into(),
            "--export-3mf=sliced.3mf".into(),
            format!("--outputdir={}", folder.display()),
            input.to_str().unwrap().into(),
        ]
    });
    assert_ne!(input, input.canonicalize().unwrap());
    let estimate = safety
        .prepare("job", &input, "bambu", Options::default())
        .await
        .unwrap();
    assert_eq!(estimate.seconds, Some(123));
    let mut archive =
        zip::ZipArchive::new(std::fs::File::open(dir.join("sliced.3mf")).unwrap()).unwrap();
    assert!(archive.by_name("Metadata/plate_1.gcode").is_ok());
    for result in [
        safety.start("job").await,
        safety.cancel("job").await,
        safety.pause("bambu").await,
        safety.resume("bambu").await,
    ] {
        assert!(result.unwrap_err().to_string().contains("lan_control"));
    }

    for (i, path) in [
        "/api/v1/jobs/job/start",
        "/api/v1/jobs/job/cancel",
        "/api/v1/printers/bambu/pause",
        "/api/v1/printers/bambu/resume",
    ]
    .into_iter()
    .enumerate()
    {
        let response = app
            .clone()
            .oneshot(Request::post(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = app
            .clone()
            .oneshot(
                Request::post(path)
                    .header("Plugin-Confirmation", format!("{i:064x}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("lan_control"));
    }
    assert_eq!(fake.requests.load(Ordering::SeqCst), 2);
    // Read all fixture metadata so the same helper stays warning-free in both test targets.
    assert!(!fake.pem.is_empty());
    assert_ne!(fake.port, 0);
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 2);
}

use dutchman_print::config::Printer as PrinterConfig;
use dutchman_print::safety::hash;
#[path = "helpers/ftps.rs"]
mod ftps;
fn copy_config(config: &Config) -> Config {
    Config {
        cost: None,

        history: Default::default(),
        backend: dutchman_print::config::Backend {
            kind: config.backend.kind.clone(),
            slice: config.backend.slice,
        },
        slicer: config.slicer.clone(),
        slicers: config.slicers.clone(),
        mqtt: config.mqtt.clone(),
        messages: config.messages.clone(),
        notify: config.notify.clone(),
        folders: Vec::new(),
        slicer_upload: Default::default(),
        printers: config.printers.clone(),
        server: Default::default(),
        projects: Default::default(),
        access: Default::default(),
    }
}
struct Control {
    fake: Fake,
    ftps: ftps::Fake,
    safety: Safety,
    app: axum::Router,
    backend: Arc<Printers>,
    config: Config,
    dir: tempfile::TempDir,
    input: std::path::PathBuf,
}
impl Control {
    async fn new() -> Self {
        Self::with_size(false).await
    }
    async fn with_size(wrong_size: bool) -> Self {
        Self::with_mapping(wrong_size, false).await
    }
    async fn with_mapping(wrong_size: bool, mapped: bool) -> Self {
        Self::with_mode(wrong_size, mapped, "").await
    }
    async fn with_mode(wrong_size: bool, mapped: bool, mode: &str) -> Self {
        let fake = Fake::new().await;
        fake.ready.store(true, Ordering::SeqCst);
        let ftps = ftps::Fake::with_server(
            fake.server.clone(),
            fake.cert.to_vec(),
            fake.pem.clone(),
            false,
            wrong_size,
            0,
        )
        .await;
        let dir = tempfile::Builder::new()
            .prefix("bambu control= ")
            .tempdir()
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (category, name) in [
            ("machine", "Machine"),
            ("process", "Draft"),
            ("filament", "PLA"),
        ] {
            let folder = root.join("presets/user/default").join(category);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("preset.json"), json!({"name":name}).to_string()).unwrap();
        }
        let input = slicer_fixture::input(&root, |input| {
            let folder = input.parent().unwrap();
            vec![
                format!("--datadir={}", folder.join("presets").display()),
                format!(
                    "--load-filaments={}",
                    folder
                        .join("presets/user/default/filament/preset.json")
                        .display()
                ),
                format!(
                    "--load-settings={};{}",
                    folder
                        .join("presets/user/default/machine/preset.json")
                        .display(),
                    folder
                        .join("presets/user/default/process/preset.json")
                        .display()
                ),
                "--slice=0".into(),
                "--export-3mf=sliced.3mf".into(),
                format!("--outputdir={}", folder.display()),
                input.to_str().unwrap().into(),
            ]
        });
        let config = Config {
            cost: None,

            history: Default::default(),
            backend: dutchman_print::config::Backend {
                kind: "printers".into(),
                slice: false,
            },
            slicer: Some(
                toml::from_str(&format!(
                    "kind = 'orcaslicer'\npath = {:?}\ndatadir = {:?}",
                    env!("CARGO_BIN_EXE_dutchman-fake-slicer"),
                    root.join("presets").to_str().unwrap()
                ))
                .unwrap(),
            ),
            slicers: Default::default(),
            mqtt: None,
            messages: Vec::new(),
            notify: None,
            folders: Vec::new(),
            slicer_upload: Default::default(),
            server: Default::default(),
            projects: Default::default(),
            access: Default::default(),
            printers: vec![dutchman_print::config::Printer {
                file_setup: Default::default(),
                kind: Some("bambu".into()),
                id: "bambu".into(),
                name: "Test printer".into(),
                model: "Synthetic".into(),
                sliced_for: vec!["Example A9".into()],
                host: Some("127.0.0.1".into()),
                port: Some(fake.port),
                ftps_port: ftps.config.ftps_port,
                serial: Some("TESTSERIAL".into()),
                access_code: Some("test-access".into()),
                cert_sha256: Some(dutchman_print::safety::hash(fake.cert.as_ref())),
                lan_control: true,
                ams_mapping: if mapped {
                    if mode == "multi" {
                        [("1".into(), 5), ("2".into(), 0)].into()
                    } else {
                        [("1".into(), 5)].into()
                    }
                } else {
                    Default::default()
                },
                printer_profile: Some("Machine".into()),
                print_profile: Some("Draft".into()),
                filament_profile: Some("PLA".into()),
                ..Default::default()
            }],
        };
        let backend = Arc::new(
            Printers::new(copy_config(&config))
                .unwrap()
                .with_store(root.join("jobs.json")),
        );
        std::fs::write(root.join("mode"), mode).unwrap();
        let safety = Safety::new(backend.clone());
        safety.printers().await.unwrap();
        safety
            .prepare("control", &input, "bambu", Options::default())
            .await
            .unwrap();
        safety.save(&root.join("safety.json")).await.unwrap();
        let app = dutchman_print::router(
            backend.clone(),
            dutchman_print::ServerConfig {
                storage: dutchman_print::StorageConfig {
                    data_dir: root.clone(),
                    min_free: 0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        Self {
            app,
            config,
            fake,
            ftps,
            safety,
            backend,
            dir,
            input,
        }
    }
    async fn machine(&self, action: &str, job: Option<&str>) -> Result<serde_json::Value, String> {
        machine(&self.app, action, job).await
    }
    async fn status(&self) -> dutchman_print::backend::Printer {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::get("/api/v1/printers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        serde_json::from_slice::<Vec<dutchman_print::backend::Printer>>(&body)
            .unwrap()
            .remove(0)
    }
    /// Sends a report and waits until the client has processed it. Reports arrive in
    /// order, so a marker progress value seen in status means the report was handled.
    async fn report(&self, report: serde_json::Value) {
        self.fake.reports.send(report).unwrap();
        let marker = if self.status().await.progress == Some(0.37) {
            38
        } else {
            37
        };
        self.fake
            .reports
            .send(json!({"print":{"mc_percent":marker}}))
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if self.status().await.progress == Some(f64::from(marker) / 100.0) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    async fn clear(&self) -> Result<(), String> {
        self.machine("clear", None).await.map(|_| ())
    }
    async fn start(&self) -> Result<dutchman_print::backend::Job, String> {
        let value = self.machine("start", Some("control")).await?;
        serde_json::from_value(value).map_err(|e| e.to_string())
    }
    async fn action(&self, action: &str) -> Result<dutchman_print::backend::Job, String> {
        let value = self
            .machine(action, (action == "cancel").then_some("control"))
            .await?;
        serde_json::from_value(value).map_err(|e| e.to_string())
    }
    async fn clear_start(&self) -> dutchman_print::backend::Job {
        self.clear().await.unwrap();
        self.start().await.unwrap()
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn control_lifecycle_and_finish_consume_clearance() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    assert_eq!(c.status().await.controls, controls::ALL);
    let refusal = c.start().await.unwrap_err();
    assert!(refusal.contains("confirm it is clear"), "{refusal}");
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.clear_start().await.state, JobState::Printing);
    assert!(c.ftps.received.load(Ordering::SeqCst) > 0);
    assert_eq!(c.action("pause").await.unwrap().state, JobState::Paused);
    assert_eq!(c.action("resume").await.unwrap().state, JobState::Printing);
    let name = c.backend.job("control").await.unwrap();
    assert_eq!(name.state, JobState::Printing);
    let commands = c.fake.commands.lock().await.clone();
    for (index, command) in ["project_file", "pause", "resume"].iter().enumerate() {
        assert_eq!(commands[index]["print"]["command"], *command);
        assert!(commands[index]["print"]["sequence_id"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .is_ok());
    }
    let name = format!("dutchman-{}", dutchman_print::safety::hash(b"control"));
    let archive = std::fs::read(c.dir.path().join("sliced.3mf")).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).unwrap();
    let mut gcode = Vec::new();
    use std::io::Read as _;
    zip.by_name("Metadata/plate_1.gcode")
        .unwrap()
        .read_to_end(&mut gcode)
        .unwrap();
    use md5::{Digest as _, Md5};
    let checksum: String = Md5::digest(&gcode)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        commands[0],
        json!({"print":{"command":"project_file","sequence_id":commands[0]["print"]["sequence_id"],"param":"Metadata/plate_1.gcode","project_id":"0","profile_id":"0","task_id":"0","subtask_id":"0","subtask_name":name,"url":format!("file:///sdcard/{name}.gcode.3mf"),"md5":checksum,"timelapse":false,"bed_type":"auto","bed_leveling":true,"flow_cali":false,"vibration_cali":false,"layer_inspect":false,"use_ams":false,"ams_mapping":""}})
    );
    assert_eq!(commands[1]["print"].as_object().unwrap().len(), 3);
    assert_eq!(commands[1]["print"]["param"], "");
    c.report(json!({"print":{"gcode_state":"FINISH","print_error":42}}))
        .await;
    assert_eq!(c.safety.job("control").await.unwrap().state, JobState::Done);
    c.report(json!({"print":{"gcode_state":"FINISH","print_error":0}}))
        .await;
    assert_eq!(c.safety.job("control").await.unwrap().state, JobState::Done);
    assert_eq!(c.status().await.needs_clearing, Some(true));
    assert!(c.action("pause").await.is_err());
    c.report(json!({"print":{"gcode_state":"IDLE"}})).await;
    c.clear().await.unwrap();
    assert_eq!(c.status().await.needs_clearing, Some(false));
}
#[tokio::test(flavor = "multi_thread")]
async fn stop_only_the_tracked_live_job() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.clear_start().await;
    c.report(json!({"print":{"gcode_state":"NEW_STATE"}})).await;
    assert_eq!(c.status().await.state, PrinterState::Error);

    assert_eq!(c.action("cancel").await.unwrap().state, JobState::Cancelled);
    assert_eq!(c.status().await.needs_clearing, Some(true));
    let count = c.fake.commands.lock().await.len();
    assert!(c.action("cancel").await.is_err());
    assert!(c.action("resume").await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), count);
}
#[tokio::test(flavor = "multi_thread")]
async fn replacement_live_job_blocks_control() {
    let c = Control::new().await;
    c.clear_start().await;
    c.report(json!({"print":{"gcode_state":"RUNNING","subtask_name":"another job"}}))
        .await;
    assert!(c.action("pause").await.is_err());
    assert!(c.action("cancel").await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), 1);
}
#[tokio::test(flavor = "multi_thread")]
async fn authorization_rejects_start_and_never_repeats_it() {
    let c = Control::new().await;
    c.fake.authorization.store(true, Ordering::SeqCst);
    c.clear().await.unwrap();
    let error = c.start().await.unwrap_err().to_string();
    assert!(
        error.contains("rejected") && error.contains("authorization"),
        "{error}"
    );
    assert!(c
        .backend
        .start("control")
        .await
        .unwrap_err()
        .to_string()
        .contains("already attempted"));
    assert_eq!(c.fake.commands.lock().await.len(), 1);
    assert!(std::fs::read_to_string(c.dir.path().join("jobs.json"))
        .unwrap()
        .contains("\"attempted\":true"));
}
#[tokio::test(flavor = "multi_thread")]
async fn lost_start_reply_reconciles_without_resending() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.fake.lose_reply.store(true, Ordering::SeqCst);
    c.clear().await.unwrap();
    let _ = c.start().await;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while c.fake.credentials.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let command = c.fake.commands.lock().await[0].clone();
    c.report(json!({"print":{"gcode_state":"RUNNING","print_error":0,"subtask_name":command["print"]["subtask_name"],"gcode_start_time":command["print"]["sequence_id"]}})).await;
    assert_eq!(
        c.safety.job("control").await.unwrap().state,
        JobState::Printing
    );
    assert!(c.backend.start("control").await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), 1);
}
#[tokio::test(flavor = "multi_thread")]
async fn reviewed_archive_must_not_change() {
    let c = Control::new().await;
    assert!(c.input.is_file());
    std::fs::write(c.dir.path().join("sliced.3mf"), b"changed").unwrap();
    c.clear().await.unwrap();
    assert!(c.start().await.unwrap_err().to_string().contains("changed"));
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
}
#[tokio::test(flavor = "multi_thread")]
async fn delivery_success_without_state_change_is_not_confirmed() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.fake.no_state.store(true, Ordering::SeqCst);
    c.clear().await.unwrap();
    let error = c.start().await.unwrap_err().to_string();
    assert!(error.contains("not confirmed"), "{error}");
    assert_eq!(
        c.safety.job("control").await.unwrap().state,
        JobState::Ready
    );
    assert!(c.backend.start("control").await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), 1);
}
#[tokio::test(flavor = "multi_thread")]
async fn failed_upload_never_sends_start() {
    let c = Control::with_size(true).await;
    c.clear().await.unwrap();
    assert!(c.start().await.is_err());
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 1);
}
#[tokio::test(flavor = "multi_thread")]
async fn authorization_rejects_live_control_without_claiming_transition() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.clear_start().await;
    c.fake.authorization.store(true, Ordering::SeqCst);
    let error = c.action("pause").await.unwrap_err().to_string();
    assert!(error.contains("rejected"));
    assert_eq!(
        c.safety.job("control").await.unwrap().state,
        JobState::Printing
    );
}
#[tokio::test(flavor = "multi_thread")]
async fn multi_filament_prepare_names_every_missing_assignment() {
    let c = Control::new().await;
    std::fs::write(c.dir.path().join("mode"), "multi").unwrap();
    let error = c
        .safety
        .prepare("multi", &c.input, "bambu", Options::default())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("filament 1 (PLA)"), "{error}");
    assert!(error.contains("filament 2 (PETG)"), "{error}");
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
}
#[tokio::test(flavor = "multi_thread")]
async fn another_execution_of_the_same_file_is_not_the_tracked_job() {
    let c = Control::new().await;
    c.clear_start().await;
    let command = c.fake.commands.lock().await[0].clone();
    c.report(json!({"print":{"gcode_state":"RUNNING","subtask_name":command["print"]["subtask_name"],"gcode_start_time":"99999999999999"}})).await;
    assert!(c.action("pause").await.is_err());
    assert!(c.action("cancel").await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_states_allow_clearance_and_a_second_job() {
    use dutchman_print::backend::JobState;
    for terminal in ["FINISH", "FAILED"] {
        let mut c = Control::new().await;
        c.clear_start().await;
        c.report(json!({"print":{"gcode_state":terminal,"print_error":42}}))
            .await;
        assert_eq!(
            c.safety.job("control").await.unwrap().state,
            if terminal == "FINISH" {
                JobState::Done
            } else {
                JobState::Failed
            }
        );
        assert_eq!(c.status().await.state, PrinterState::Idle);
        assert_eq!(c.status().await.needs_clearing, Some(true));
        c.safety
            .prepare("second", &c.input, "bambu", Options::default())
            .await
            .unwrap();
        c.safety
            .save(&c.dir.path().join("safety.json"))
            .await
            .unwrap();
        c.backend
            .save(&c.dir.path().join("jobs.json"))
            .await
            .unwrap();
        // Reload prepared reviews; clearance itself must be reacquired by the running service.
        c.app = dutchman_print::router(
            c.backend.clone(),
            dutchman_print::ServerConfig {
                storage: dutchman_print::StorageConfig {
                    data_dir: c.dir.path().to_owned(),
                    min_free: 0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(c.machine("start", Some("second")).await.is_err());
        c.clear().await.unwrap();
        assert_eq!(c.status().await.needs_clearing, Some(false));
        // Repeating the historical error is harmless; a changed error is active.
        c.report(json!({"print":{"print_error":42}})).await;
        assert_eq!(
            c.machine("start", Some("second")).await.unwrap()["state"],
            "printing"
        );
        assert_eq!(c.fake.commands.lock().await.len(), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_error_changes_are_active() {
    let c = Control::new().await;
    c.report(json!({"print":{"gcode_state":"FAILED","print_error":42}}))
        .await;
    c.clear().await.unwrap();
    c.report(json!({"print":{"gcode_state":"IDLE"}})).await;
    assert_eq!(c.status().await.state, PrinterState::Idle);
    c.report(json!({"print":{"print_error":43}})).await;
    assert_eq!(c.status().await.state, PrinterState::Error);
    assert!(c.start().await.is_err());
    assert!(c.clear().await.is_err());
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn hms_severity_and_attention_pause() {
    let c = Control::new().await;
    for level in [1, 2] {
        c.report(
            json!({"print":{"hms":[{"attr":0x03000000u32 | (level << 8),"code":0x00040007}]}}),
        )
        .await;
        let p = c.status().await;
        assert_eq!(p.state, PrinterState::Error);
        let detail = p.detail.unwrap();
        assert!(
            detail.contains(&format!("0300_0{level}00_0004_0007")),
            "{detail}"
        );
        assert!(detail.contains("https://wiki.bambulab.com/en/x1/troubleshooting/hmscode/"));
        assert!(c.start().await.is_err());
        // Also exercise the backend guard independently of challenge issuance.
        assert!(c
            .backend
            .start("control")
            .await
            .unwrap_err()
            .to_string()
            .contains("HMS"));
    }
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    c.report(json!({"print":{"hms":[{"attr":0x03000400,"code":0x00010007}]}}))
        .await;
    assert_eq!(c.status().await.state, PrinterState::Idle);
    c.clear_start().await;
    c.report(json!({"print":{"gcode_state":"PAUSE"}})).await;
    let p = c.status().await;
    assert_eq!(p.state, PrinterState::Attention);
    assert!(p.detail.unwrap().contains("Needs attention"));
    assert!(c.action("resume").await.is_err());
    assert!(c.safety.resume("bambu").await.is_err());
    // Stop remains available even when a serious fault requires attention.
    c.report(json!({"print":{"hms":[{"attr":0x03000200,"code":0x00040007}]}}))
        .await;
    assert_eq!(c.status().await.state, PrinterState::Attention);
    assert!(c.action("cancel").await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn nozzle_and_material_mismatches_refuse_before_upload() {
    for (report, expected) in [
        (json!({"nozzle_diameter":"0.2"}), ["0.4", "0.2"]),
        (json!({"vt_tray":{"tray_type":"PETG"}}), ["PLA", "PETG"]),
    ] {
        let c = Control::new().await;
        c.report(json!({"print":report})).await;
        c.clear().await.unwrap();
        let error = c.start().await.unwrap_err();
        for text in expected {
            assert!(error.contains(text), "{error}");
        }
        assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
        assert!(c.fake.commands.lock().await.is_empty());
    }
    let c = Control::with_mapping(false, true).await;
    c.report(json!({"print":{"ams":{"ams":[{"id":"1","tray":[{"id":"1","tray_type":"PETG"}]}]}}}))
        .await;
    c.clear().await.unwrap();
    let error = c.start().await.unwrap_err();
    for text in ["AMS slot 5", "PLA", "PETG"] {
        assert!(error.contains(text), "{error}");
    }
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    c.report(json!({"print":{"ams":{"ams":[{"id":"1","tray":[{"id":"1","tray_type":"PLA"}]}]}}}))
        .await;
    c.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_after_reconnect_uses_live_delta_and_matching_cached_identity() {
    let c = Control::new().await;
    c.clear_start().await;
    let count = c.fake.connections.load(Ordering::SeqCst);
    let requests = c.fake.requests.load(Ordering::SeqCst);
    c.fake.reports.send(serde_json::Value::Null).unwrap();
    Fake::wait(&c.fake.connections, count + 1).await;
    c.report(json!({"print":{"bed_temper":40}})).await;
    assert_eq!(c.status().await.state, PrinterState::Printing);
    assert_eq!(c.fake.requests.load(Ordering::SeqCst), requests);
    c.action("cancel").await.unwrap();
    assert_eq!(
        c.fake.commands.lock().await.last().unwrap()["print"]["command"],
        "stop"
    );
}

// A temperature/progress delta must not authorize control of a cached execution.
#[tokio::test(flavor = "multi_thread")]
async fn pause_and_resume_after_reconnect_require_current_execution() {
    for action in ["pause", "resume"] {
        for replacement in [false, true] {
            let c = Control::new().await;
            c.clear_start().await;
            if action == "resume" {
                c.action("pause").await.unwrap();
            }
            let identity = c.fake.commands.lock().await[0]["print"]["subtask_name"].clone();
            let start = c.fake.commands.lock().await[0]["print"]["sequence_id"].clone();
            let count = c.fake.connections.load(Ordering::SeqCst);
            c.fake.reports.send(serde_json::Value::Null).unwrap();
            Fake::wait(&c.fake.connections, count + 1).await;
            c.report(json!({"print":{"bed_temper":40}})).await;
            let commands = c.fake.commands.lock().await.len();
            assert!(c.action(action).await.is_err());
            assert_eq!(c.fake.commands.lock().await.len(), commands);
            // State and name alone cannot reuse the previous start time.
            c.report(json!({"print":{
                "gcode_state": if action == "pause" { "RUNNING" } else { "PAUSE" },
                "subtask_name": identity
            }}))
            .await;
            assert!(c.action(action).await.is_err());
            assert_eq!(c.fake.commands.lock().await.len(), commands);
            c.report(
                json!({"print":{"gcode_start_time": if replacement { json!("5678") } else { start }}}),
            )
            .await;
            if replacement {
                assert!(c.action(action).await.is_err());
                assert_eq!(c.fake.commands.lock().await.len(), commands);
            } else {
                c.action(action).await.unwrap();
                assert_eq!(c.fake.commands.lock().await.len(), commands + 1);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nozzle_material_requirement_is_enforced() {
    let c = Control::with_mode(false, false, "hardened").await;
    c.clear().await.unwrap();
    let error = c.start().await.unwrap_err();
    for material in ["hardened_steel", "stainless_steel"] {
        assert!(error.contains(material), "{error}");
    }
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    c.report(json!({"print":{"nozzle_type":"hardened_steel"}}))
        .await;
    c.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn every_mapped_filament_is_checked_and_tray_deltas_merge() {
    let c = Control::with_mode(false, true, "multi").await;
    c.report(json!({"print":{"ams":{"ams":[
        {"id":"1","tray":[{"id":"1","tray_type":"PLA"}]},
        {"id":"0","tray":[{"id":"0","tray_type":"PLA"}]}
    ]}}}))
    .await;
    c.clear().await.unwrap();
    let error = c.start().await.unwrap_err();
    for text in ["filament 2", "AMS slot 0", "PETG", "PLA"] {
        assert!(error.contains(text), "{error}");
    }
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    c.report(json!({"print":{"ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_type":"PETG"}]}]}}}))
        .await;
    c.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_between_polls_revokes_server_clearance() {
    let c = Control::new().await;
    c.clear().await.unwrap();
    assert_eq!(c.status().await.needs_clearing, Some(false));
    let count = c.fake.connections.load(Ordering::SeqCst);
    c.fake.reports.send(serde_json::Value::Null).unwrap();
    Fake::wait(&c.fake.connections, count + 1).await;
    c.fake
        .reports
        .send(json!({"print":{"bed_temper":40}}))
        .unwrap();
    assert!(c.start().await.is_err());
    assert!(c.fake.commands.lock().await.is_empty());
    c.report(json!({"print":{"gcode_state":"IDLE","bed_temper":40,"nozzle_diameter":"0.4","nozzle_type":"stainless_steel","vt_tray":{"tray_type":"PLA"},"print_error":0,"hms":[]}})).await;
    assert_eq!(c.status().await.state, PrinterState::Idle);
    assert_eq!(c.status().await.needs_clearing, Some(true));
    assert!(c.start().await.is_err());
    c.clear().await.unwrap();
    c.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_wait_for_later_reports_without_resending() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.clear_start().await;
    c.fake.no_state.store(true, Ordering::SeqCst);
    for (action, state, expected) in [
        ("pause", "PAUSE", JobState::Paused),
        ("resume", "RUNNING", JobState::Printing),
        ("cancel", "FAILED", JobState::Cancelled),
    ] {
        let count = c.fake.commands.lock().await.len();
        let transition = async {
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                loop {
                    if c.fake.commands.lock().await.len() > count {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            c.fake
                .reports
                .send(json!({"print":{"gcode_state":state}}))
                .unwrap();
        };
        let (result, ()) = tokio::join!(c.action(action), transition);
        assert_eq!(result.unwrap().state, expected);
        assert_eq!(c.fake.commands.lock().await.len(), count + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn independent_printers_and_stop_during_start_poll() {
    use dutchman_print::backend::JobState;
    use std::time::Duration;
    use tokio::time::timeout;
    for pending in [false, true] {
        let a = Control::new().await;
        let b = Control::new().await;
        let mut config = copy_config(&a.config);
        let mut other = b.config.printers[0].clone();
        other.id = "other".into();
        config.printers.push(other);
        let backend = Arc::new(Safety::new(Arc::new(Printers::new(config).unwrap())));
        backend
            .prepare("one", &a.input, "bambu", Options::default())
            .await
            .unwrap();
        backend
            .prepare("two", &a.input, "other", Options::default())
            .await
            .unwrap();
        backend.clear("other").await.unwrap();
        backend.start("two").await.unwrap();
        backend.clear("bambu").await.unwrap();
        if pending {
            a.fake.no_state.store(true, Ordering::SeqCst);
        } else {
            a.ftps.block_upload.store(true, Ordering::SeqCst);
        }
        let start = tokio::spawn({
            let backend = backend.clone();
            async move { backend.start("one").await }
        });
        timeout(Duration::from_secs(30), async {
            if pending {
                let command = loop {
                    if let Some(command) = a.fake.commands.lock().await.first().cloned() { break command; }
                    tokio::task::yield_now().await;
                };
                a.fake.reports.send(json!({"print":{"gcode_state":"PAUSE","subtask_name":command["print"]["subtask_name"],"gcode_start_time":"1234","print_error":0}})).unwrap();
                loop {
                    if backend.printer("bambu").await.unwrap().state == PrinterState::Paused { break; }
                    tokio::task::yield_now().await;
                }
            } else { a.ftps.entered.notified().await; }
        }).await.unwrap();
        assert!(!start.is_finished());
        timeout(Duration::from_secs(30), async {
            assert_eq!(
                backend.printer("other").await.unwrap().state,
                PrinterState::Printing
            );
            assert_eq!(backend.job("two").await.unwrap().state, JobState::Printing);
            backend
                .review_action("cancel", "other", Some("two"))
                .await
                .unwrap();
            assert_eq!(
                backend.cancel("two").await.unwrap().state,
                JobState::Cancelled
            );
        })
        .await
        .unwrap();
        if pending {
            a.fake.no_state.store(false, Ordering::SeqCst);
            assert_eq!(
                timeout(Duration::from_secs(30), backend.cancel("one"))
                    .await
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Cancelled
            );
            assert_eq!(
                timeout(Duration::from_secs(30), start)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Cancelled
            );
            assert_eq!(backend.job("one").await.unwrap().state, JobState::Cancelled);
            assert_eq!(a.fake.commands.lock().await.len(), 2);
        } else {
            a.ftps.release.notify_one();
            assert_eq!(
                timeout(Duration::from_secs(30), start)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .state,
                JobState::Printing
            );
        }
        assert_eq!(b.fake.commands.lock().await.len(), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_overtakes_pause_and_resume_polls() {
    use dutchman_print::backend::JobState;
    use std::time::Duration;
    use tokio::time::timeout;
    for resume in [false, true] {
        let c = Control::new().await;
        c.backend.start("control").await.unwrap();
        if resume {
            c.backend.pause("bambu").await.unwrap();
        }
        let count = c.fake.commands.lock().await.len();
        c.fake.no_state.store(true, Ordering::SeqCst);
        let command = tokio::spawn({
            let backend = c.backend.clone();
            async move {
                if resume {
                    backend.resume("bambu").await
                } else {
                    backend.pause("bambu").await
                }
            }
        });
        timeout(Duration::from_secs(30), async {
            while c.fake.processed.load(Ordering::SeqCst) == count {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!command.is_finished());
        c.fake.no_state.store(false, Ordering::SeqCst);
        let live = c.backend.printer("bambu").await.unwrap();
        assert_eq!(
            timeout(
                Duration::from_secs(30),
                c.backend.stop(
                    "bambu",
                    live.job_id.as_deref().unwrap(),
                    live.job_name.as_deref().unwrap(),
                    live.job_path.as_deref()
                )
            )
            .await
            .unwrap()
            .unwrap()
            .state,
            PrinterState::Idle
        );
        assert_eq!(
            timeout(Duration::from_secs(30), command)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        assert_eq!(c.fake.commands.lock().await.len(), count + 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn printer_stop_external_attention_job_does_not_delete_external_file() {
    let c = Control::new().await;
    c.report(json!({"print":{"gcode_state":"PAUSE","subtask_name":"External cube","gcode_start_time":123,"hms":[{"attr":768,"code":1}]}})).await;
    assert_eq!(c.status().await.state, PrinterState::Attention);
    let result = c.machine("stop", None).await.unwrap();
    assert_eq!(result["state"], "idle");
    assert_eq!(result["needs_clearing"], true);
    assert_eq!(c.fake.commands.lock().await.len(), 1);
    assert_eq!(c.fake.commands.lock().await[0]["print"]["command"], "stop");
    assert_eq!(c.fake.connections.load(Ordering::SeqCst), 1);
    assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_sd_card_blocks_upload_and_terminal_files_are_removed() {
    use dutchman_print::backend::JobState;
    let c = Control::new().await;
    c.report(json!({"print":{"sdcard":false}})).await;
    c.clear().await.unwrap();
    assert!(c.start().await.unwrap_err().contains("SD card"));
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    assert!(c.fake.commands.lock().await.is_empty());
    c.report(json!({"print":{"sdcard":true}})).await;
    c.clear_start().await;
    assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 0);
    c.report(json!({"print":{"gcode_state":"FINISH"}})).await;
    // Reading a finished job never deletes its file; forgetting it does.
    assert_eq!(c.safety.job("control").await.unwrap().state, JobState::Done);
    assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 0);
    c.backend.forget("control").await.unwrap();
    assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_cancelled_failed_and_uploaded_ready_files() {
    use dutchman_print::backend::JobState;
    for cancelled in [false, true] {
        let c = Control::new().await;
        c.clear_start().await;
        let job = if cancelled {
            c.action("cancel").await.unwrap()
        } else {
            c.report(json!({"print":{"gcode_state":"FAILED","print_error":42}}))
                .await;
            let job = c.safety.job("control").await.unwrap();
            // Reading a failed job never deletes its file; forgetting it does.
            assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 0);
            c.backend.forget("control").await.unwrap();
            job
        };
        assert_eq!(
            job.state,
            if cancelled {
                JobState::Cancelled
            } else {
                JobState::Failed
            }
        );
        assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 1);
    }
    for forget in [false, true] {
        let c = Control::new().await;
        c.ftps.block_upload.store(true, Ordering::SeqCst);
        let start = tokio::spawn({
            let b = c.backend.clone();
            async move { b.start("control").await }
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            c.ftps.entered.notified(),
        )
        .await
        .unwrap();
        c.report(json!({"print":{"gcode_state":"PAUSE"}})).await;
        c.ftps.release.notify_one();
        assert!(start.await.unwrap().is_err());
        assert_eq!(
            c.backend.job("control").await.unwrap().state,
            JobState::Ready
        );
        c.report(json!({"print":{"gcode_state":"IDLE"}})).await;
        if forget {
            c.backend.forget("control").await.unwrap();
        } else {
            assert_eq!(
                c.backend.cancel("control").await.unwrap().state,
                JobState::Cancelled
            );
        }
        assert_eq!(c.ftps.deleted.load(Ordering::SeqCst), 1);
        assert!(c.fake.commands.lock().await.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_controls_refuse_challenges_without_connecting() {
    let f = Fake::new().await;
    let config = Config {
        cost: None,

        history: Default::default(),
        backend: dutchman_print::config::Backend {
            kind: "printers".into(),
            slice: false,
        },
        slicer: Some(dutchman_print::slicer::Config {
            kind: "orcaslicer".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: Vec::new(),
            timeout_seconds: 600,
        }),
        slicers: Default::default(),
        mqtt: None,
        messages: Vec::new(),
        notify: None,
        folders: Vec::new(),
        slicer_upload: Default::default(),
        server: Default::default(),
        projects: Default::default(),
        access: Default::default(),
        printers: vec![dutchman_print::config::Printer {
            file_setup: Default::default(),
            kind: Some("bambu".into()),
            id: "bambu".into(),
            name: "Bambu".into(),
            model: "Synthetic".into(),
            host: Some("127.0.0.1".into()),
            port: Some(f.port),
            serial: Some("TESTSERIAL".into()),
            printer_profile: Some("Machine".into()),
            print_profile: Some("Draft".into()),
            filament_profile: Some("PLA".into()),
            access_code: Some("test-access".into()),
            cert_sha256: Some(dutchman_print::safety::hash(f.cert.as_ref())),
            ..Default::default()
        }],
    };
    let raw = Arc::new(Printers::new(config).unwrap());
    let (dir, app) = controls::app_backend(raw.clone());
    let saved = dir.path().join("restored.json");
    std::fs::write(
        &saved,
        json!({"restored": {
            "job": {"id":"restored", "printer":"bambu", "name":"Synthetic", "state":"ready",
                "estimate":{}, "progress":null, "seconds_left":null},
            "path":"synthetic.3mf", "digest":"synthetic", "info":null, "profiles":null,
            "remote":null, "attempted":true, "filename":"synthetic.gcode.3mf"
        }})
        .to_string(),
    )
    .unwrap();
    raw.restore(&saved).await.unwrap();
    let safety = Safety::new(raw.clone());
    assert!(safety
        .start("restored")
        .await
        .unwrap_err()
        .to_string()
        .contains("lan_control"));
    assert!(safety
        .cancel("restored")
        .await
        .unwrap_err()
        .to_string()
        .contains("lan_control"));
    raw.forget("restored").await.unwrap();
    controls::unsupported(&app, "bambu", controls::ALL).await;
    assert_eq!(f.connections.load(Ordering::SeqCst), 0);
    assert_eq!(f.requests.load(Ordering::SeqCst), 0);
    controls::listed(&app, &[]).await;
}

#[tokio::test]
async fn persistent_monitor_shutdown_sends_one_mqtt_disconnect() {
    let fake = Fake::new().await;
    let config = format!(
        r#"
[backend]
kind = "printers"
[slicer]
kind = "orcaslicer"
[[printers]]
kind = "bambu"
id = "bambu"
name = "Test Bambu"
model = "Synthetic"
printer_profile = "Machine"
print_profile = "Draft"
filament_profile = "PLA"
host = "127.0.0.1"
port = {}
serial = "TESTSERIAL"
access_code = "test-access"
cert_sha256 = "{}"
"#,
        fake.port,
        dutchman_print::safety::hash(fake.cert.as_ref())
    );
    let backend = Safety::new(Arc::new(
        Printers::new(toml::from_str(&config).unwrap()).unwrap(),
    ));
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        PrinterState::Idle
    );
    backend.shutdown().await.unwrap();
    Fake::wait(&fake.disconnects, 1).await;
    backend.shutdown().await.unwrap();
    assert_eq!(
        backend.printers().await.unwrap()[0].state,
        PrinterState::Offline
    );
    assert_eq!(fake.disconnects.load(Ordering::SeqCst), 1);
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    assert!(fake.commands.lock().await.is_empty());
}

#[tokio::test]
async fn checklist_sends_no_machine_commands() {
    let c = Control::new().await;
    let before = c.fake.commands.lock().await.len();
    dutchman_print::check::read(c.backend.as_ref(), "bambu", None)
        .await
        .unwrap();
    assert_eq!(c.fake.commands.lock().await.len(), before);
}

#[tokio::test]
async fn rejected_bambu_credentials_stay_out_of_public_diagnostics() {
    // MQTT rejects CONNECT credentials with CONNACK, rather than HTTP status codes.
    let fake = Fake::new().await;
    let secret = "RedactionBambuAccess_94c1_unique";
    let text = format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='orcaslicer'\npath='{}'\ndatadir='{}'\n[[printers]]\nkind='bambu'\nid='bambu'\nname='Synthetic'\nmodel='Synthetic'\nhost='127.0.0.1'\nport={}\nserial='TESTSERIAL'\naccess_code='{secret}'\ncert_sha256='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n",
        env!("CARGO_BIN_EXE_dutchman-fake-slicer"),
        std::env::temp_dir().display(),
        fake.port, dutchman_print::safety::hash(fake.cert.as_ref())
    );
    let clean = |text: &str| assert!(!text.contains(secret), "Access code leaked");
    let config: Config = toml::from_str(&text).unwrap();
    let client = dutchman_print::bambu::Client::new(config.printers[0].clone(), true).unwrap();
    clean(&serde_json::to_string(&client.snapshot().await).unwrap());
    let error = client.ready().await.err().unwrap();
    clean(&error.to_string());
    clean(&format!("{error:?}"));
    client.shutdown().await;
    let backend = Arc::new(Printers::one_shot(toml::from_str(&text).unwrap()).unwrap());
    let (_dir, app) = controls::app_backend(backend.clone());
    clean(&serde_json::to_string(&api_printer(&app).await).unwrap());
    clean(&machine(&app, "pause", None).await.err().unwrap());
    backend.shutdown().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(path)
        .arg("--data-dir")
        .arg(dir.path().join("data"))
        .args(["printers", "--json"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    clean(&String::from_utf8_lossy(&output.stdout));
    clean(&String::from_utf8_lossy(&output.stderr));
    assert!(fake.credentials.load(Ordering::SeqCst) > 0);
}

/// The printer's status once it reports a live job; the first reads may predate the command.
async fn live_job(safety: &Safety, printer: &str) -> dutchman_print::backend::Printer {
    let began = std::time::Instant::now();
    loop {
        let live = safety.printer(printer).await.unwrap();
        if live.job_id.is_some() && live.job_name.is_some() {
            return live;
        }
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "No live job: {live:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn safety_stop_precedes_held_bambu_start_pause_and_resume_replies() {
    use dutchman_print::backend::JobState;
    use std::time::Duration;
    use tokio::time::timeout;
    for operation in ["start", "pause", "resume"] {
        let c = Arc::new(Control::new().await);
        c.safety.clear("bambu").await.unwrap();
        if operation != "start" {
            c.safety.start("control").await.unwrap();
        }
        if operation == "resume" {
            c.safety.pause("bambu").await.unwrap();
        }
        c.fake.hold_reply.store(true, Ordering::SeqCst);
        let held = tokio::spawn({
            let c = c.clone();
            async move {
                match operation {
                    "start" => c.safety.start("control").await,
                    "pause" => c.safety.pause("bambu").await,
                    _ => c.safety.resume("bambu").await,
                }
            }
        });
        timeout(Duration::from_secs(30), c.fake.entered.notified())
            .await
            .unwrap();
        let live = live_job(&c.safety, "bambu").await;
        timeout(
            Duration::from_secs(30),
            c.safety.stop(
                "bambu",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            c.fake
                .commands
                .lock()
                .await
                .iter()
                .filter(|v| v["print"]["command"] == "stop")
                .count(),
            1
        );
        c.fake.release.notify_one();
        assert_eq!(
            timeout(Duration::from_secs(30), held)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        let commands = c.fake.commands.lock().await;
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["print"]["command"] == "project_file")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["print"]["command"] == "stop")
                .count(),
            1
        );
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["print"]["command"] == "pause")
                .count(),
            usize::from(operation != "start")
        );
        assert_eq!(
            commands
                .iter()
                .filter(|v| v["print"]["command"] == "resume")
                .count(),
            usize::from(operation == "resume")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_failed_monitor_reconnects_do_not_replay_start_or_block_confirmed_stop() {
    let c = Control::new().await;
    c.clear_start().await;
    let connections = c.fake.connections.load(Ordering::SeqCst);
    c.fake.refuse_connections.store(2, Ordering::SeqCst);
    c.fake.reports.send(serde_json::Value::Null).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while c.status().await.state != PrinterState::Offline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        while c.fake.connections.load(Ordering::SeqCst) <= connections {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let command = c.fake.commands.lock().await[0].clone();
    c.report(json!({"print":{"gcode_state":"RUNNING","subtask_name":command["print"]["subtask_name"],"gcode_start_time":command["print"]["sequence_id"]}})).await;
    assert_eq!(c.status().await.state, PrinterState::Printing);
    assert_eq!(c.fake.refused_connections.load(Ordering::SeqCst), 2);
    c.action("cancel").await.unwrap();
    let commands = c.fake.commands.lock().await;
    let names: Vec<_> = commands
        .iter()
        .map(|v| v["print"]["command"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["project_file", "stop"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let c = Control::new().await;
        c.report(json!({"print":{"gcode_state":"RUNNING","subtask_name":"External cube","gcode_start_time":123}})).await;
        if let Some(file) = file {
            std::fs::write(c.dir.path().join(file), controls::DAMAGED).unwrap();
        }
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = c.dir.path().into();
        settings.storage.min_free = 0;
        let app = dutchman_print::router(c.backend.clone(), settings);
        controls::confirmed_stop(&app, "bambu").await;
        let commands = c.fake.commands.lock().await;
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["print"]["command"], "stop");
        assert_eq!(commands[0]["print"]["param"], "");
        assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
        controls::unchanged(c.dir.path(), file);
    }
}

#[path = "helpers/shutdown_matrix.rs"]
mod shutdown_matrix;

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_protocol_reply_at_shutdown() {
    for action in ["stop", "cancel"] {
        let c = Control::new().await;
        let case = shutdown_matrix::Case::prepared(
            c.backend.clone(),
            c.dir.path(),
            "bambu",
            "shutdown",
            &c.input,
            action,
        )
        .await;
        c.fake.hold_reply.store(true, Ordering::SeqCst);
        case.drain(&c.fake.entered, &c.fake.release, "bambu", action)
            .await;
        assert_eq!(
            c.fake
                .commands
                .lock()
                .await
                .iter()
                .filter(|v| v["print"]["command"] == "stop")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_before_dispatch_at_shutdown() {
    for boundary in [
        shutdown_matrix::Boundary::CommandLock,
        shutdown_matrix::Boundary::LiveStatus,
    ] {
        for action in ["stop", "cancel"] {
            let c = Control::new().await;
            let raw = c.backend.clone();
            let root = c.dir.path();
            let (case, pending) = shutdown_matrix::Case::pending_prepared(
                raw, root, "bambu", "shutdown", &c.input, action, boundary,
            )
            .await;
            let drain = case.drain(&pending.entered, &pending.release, "bambu", action);
            // No protocol Stop has been sent before the boundary is released.
            assert_eq!(
                c.fake
                    .commands
                    .lock()
                    .await
                    .iter()
                    .filter(|v| v["print"]["command"] == "stop")
                    .count(),
                0
            );
            drain.await;
            assert_eq!(
                c.fake
                    .commands
                    .lock()
                    .await
                    .iter()
                    .filter(|v| v["print"]["command"] == "stop")
                    .count(),
                1
            );
        }
    }
}

async fn control_json(
    app: &axum::Router,
    request: Request<Body>,
) -> (StatusCode, serde_json::Value) {
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        app.clone().oneshot(request),
    )
    .await
    .unwrap()
    .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn mqtt_not_sent_controls_preserve_history_and_bed_check() {
    for fault in ["connection", "login", "deadline"] {
        for action in ["stop", "pause", "resume"] {
            let c = Control::new().await;
            c.clear_start().await;
            if action == "resume" {
                c.action("pause").await.unwrap();
            }
            let (status, challenge) = control_json(
                &c.app,
                Request::post("/api/v1/confirmations")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({"action":action,"printer":"bambu"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            let before = c.status().await.needs_clearing;
            let (_, history) = control_json(
                &c.app,
                Request::get("/api/v1/history").body(Body::empty()).unwrap(),
            )
            .await;
            let count = c.fake.commands.lock().await.len();
            match fault {
                "connection" => c
                    .fake
                    .refuse_connections
                    .store(usize::MAX, Ordering::SeqCst),
                "login" => c.fake.reject_login.store(true, Ordering::SeqCst),
                _ => c.fake.hold_login.store(true, Ordering::SeqCst),
            }
            c.fake.reports.send(serde_json::Value::Null).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while c.status().await.state != PrinterState::Offline {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            // Offline is established with real socket I/O; only the command budget remains.
            tokio::time::pause();
            let (status, reply) = control_json(
                &c.app,
                Request::post(format!("/api/v1/printers/bambu/{action}"))
                    .header("Content-Type", "application/json")
                    .header("Plugin-Confirmation", "e".repeat(64))
                    .body(Body::from(
                        json!({"confirmation":challenge["id"]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{fault}/{action}: {reply}");
            assert_eq!(reply["sent"], false, "{fault}/{action}: {reply}");
            let (_, after) = control_json(
                &c.app,
                Request::get("/api/v1/history").body(Body::empty()).unwrap(),
            )
            .await;
            assert_eq!(after, history, "{fault}/{action}");
            assert_eq!(c.status().await.needs_clearing, before, "{fault}/{action}");
            assert_eq!(
                c.fake.commands.lock().await.len(),
                count,
                "{fault}/{action}"
            );
            c.backend.shutdown().await.unwrap();
            tokio::time::resume();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt_unacknowledged_controls_are_uncertain_and_never_republished() {
    // Each case owns its printer, server, and files, so the real waits can overlap.
    let case = |action: &'static str| async move {
        let c = Control::new().await;
        c.clear_start().await;
        if action == "resume" {
            c.action("pause").await.unwrap();
        }
        let count = c.fake.commands.lock().await.len();
        // Neither a PUBACK nor an application acknowledgement or state transition follows.
        c.fake.withhold_control_reply.store(true, Ordering::SeqCst);
        let reply = c.machine(action, None).await.unwrap_err();
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert!(reply.get("sent").is_none(), "{action}: {reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("not confirmed"),
            "{action}: {reply}"
        );
        assert_eq!(c.fake.commands.lock().await.len(), count + 1);
        c.fake.withhold_control_reply.store(false, Ordering::SeqCst);
        let connections = c.fake.connections.load(Ordering::SeqCst);
        c.fake.reports.send(serde_json::Value::Null).unwrap();
        Fake::wait(&c.fake.connections, connections + 1).await;
        // A fresh full report proves that the new connection has drained MQTT traffic.
        c.report(json!({"print":{"gcode_state":if action == "resume" {"PAUSE"} else {"RUNNING"}}}))
            .await;
        assert_eq!(c.fake.commands.lock().await.len(), count + 1, "{action}");
        c.backend.shutdown().await.unwrap();
    };
    tokio::join!(case("stop"), case("pause"), case("resume"));
}

/// A sliced 3MF as a slicer window exports it, with G-code for these plates.
fn sliced_3mf(plates: &[u32], nozzle: &str, filament: &str) -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let gcode = format!("; printer_model = Example A9\n; total estimated time: 2m 3s\n; nozzle_diameter = {nozzle}\nG1 X0\n");
    let mut entries = vec![
        ("3D/3dmodel.model".to_owned(), "<model/>".to_owned()),
        (
            "Metadata/project_settings.config".into(),
            json!({ "filament_type": [filament] }).to_string(),
        ),
    ];
    for plate in plates {
        entries.push((format!("Metadata/plate_{plate}.gcode"), gcode.clone()));
    }
    for (name, text) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
async fn upload(
    app: &axum::Router,
    content_type: &str,
    query: &str,
    bytes: Vec<u8>,
) -> (u16, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/jobs?printer=bambu&{query}"))
                .header("Content-Type", content_type)
                .body(Body::from(bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn sliced_3mf_starts_and_stops_as_it_was_sliced() {
    let c = Control::new().await;
    // The slicer would fail now, so the job can only come from the uploaded file.
    let started = c.dir.path().join("started");
    std::fs::remove_file(&started).unwrap();
    let bytes = sliced_3mf(&[1, 2], "0.4", "PLA");
    let query = "name=part.gcode.3mf&plate=1";
    let (status, job) = upload(&c.app, "model/3mf", query, bytes).await;
    assert_eq!(status, 201, "{job}");
    assert_eq!(job["estimate"]["sliced"], true);
    assert_eq!(job["estimate"]["seconds"], 123);
    let note = job["estimate"]["note"].as_str().unwrap();
    for part in [
        "was sliced elsewhere",
        "with this printer's build volume",
        "material is compared with the loaded filament only before Start",
        "names the printer model \"Example A9\", which matches this printer",
        "2 sliced plates; only plate 1",
    ] {
        assert!(note.contains(part), "{note}");
    }
    let id = job["id"].as_str().unwrap();
    let refusal = c.machine("start", Some(id)).await.unwrap_err();
    assert!(refusal.contains("confirm it is clear"), "{refusal}");
    assert!(c.fake.commands.lock().await.is_empty());
    c.clear().await.unwrap();
    let job = c.machine("start", Some(id)).await.unwrap();
    assert_eq!(job["state"], "printing");
    let job = c.machine("cancel", Some(id)).await.unwrap();
    assert_eq!(job["state"], "cancelled");
    let commands = c.fake.commands.lock().await.clone();
    assert_eq!(commands[0]["print"]["command"], "project_file");
    assert_eq!(commands[1]["print"]["command"], "stop");
    assert_eq!(commands.len(), 2);
    assert!(!started.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn sliced_3mf_passes_the_same_checks_as_a_fresh_one_before_start() {
    let c = Control::new().await;
    c.clear().await.unwrap();
    for (nozzle, filament, message) in [
        ("0.8", "PLA", "Sliced nozzle diameter 0.8 mm differs"),
        ("0.4", "PETG", "PETG"),
    ] {
        let bytes = sliced_3mf(&[1], nozzle, filament);
        let (status, job) = upload(&c.app, "model/3mf", "name=a.3mf", bytes).await;
        assert_eq!(status, 201, "{job}");
        let error = c.machine("start", job["id"].as_str()).await.unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    let gcode = b"; nozzle_diameter = 0.4\nG1 X0\n".to_vec();
    for (content_type, query, bytes, message) in [
        (
            "text/x.gcode",
            "name=a.gcode",
            gcode,
            "Bambu printers need a sliced 3MF",
        ),
        (
            "model/3mf",
            "name=a.gcode.3mf",
            sliced_3mf(&[], "0.4", "PLA"),
            "has no sliced plate.",
        ),
        (
            "model/3mf",
            "name=a.gcode.3mf",
            sliced_3mf(&[2, 3], "0.4", "PLA"),
            "several sliced plates, and Print does not guess which to print. Choose one with --plate or the plate field: 2, 3.",
        ),
        (
            "model/3mf",
            "name=a.gcode.3mf",
            sliced_3mf(&[1, 2], "0.4", "PLA"),
            "Choose one with --plate or the plate field: 1, 2.",
        ),
        (
            "model/3mf",
            "plate=2",
            sliced_3mf(&[1], "0.4", "PLA"),
            "has no sliced plate 2. Its sliced plates are: 1.",
        ),
        (
            "model/3mf",
            "plate=1",
            sliced_3mf(&[], "0.4", "PLA"),
            "is not sliced yet",
        ),
        (
            "model/3mf",
            "print_profile=Draft",
            sliced_3mf(&[1], "0.4", "PLA"),
            "slicer presets do not apply",
        ),
    ] {
        let (status, reply) = upload(&c.app, content_type, query, bytes).await;
        assert_eq!(status, 409, "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains(message),
            "{reply}"
        );
    }
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The G-code of a plate that differs from every other plate: its time and nozzle.
fn plate_gcode(plate: u32, nozzle: &str, tool: u32) -> String {
    format!(
        "; total estimated time: {plate}m 0s\n; nozzle_diameter = {nozzle}\nT{tool}\nG1 X{plate}\n"
    )
}

/// A sliced 3MF with its own G-code and preview image for each plate.
fn plates_3mf(plates: &[(u32, &str, u32)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut entries = vec![
        ("3D/3dmodel.model".to_owned(), b"<model/>".to_vec()),
        (
            "Metadata/project_settings.config".into(),
            json!({ "filament_type": ["PLA"] }).to_string().into_bytes(),
        ),
    ];
    for (plate, nozzle, tool) in plates {
        entries.push((
            format!("Metadata/plate_{plate}.gcode"),
            plate_gcode(*plate, nozzle, *tool).into_bytes(),
        ));
        entries.push((
            format!("Metadata/plate_{plate}.png"),
            [PNG, plate.to_string().as_bytes()].concat(),
        ));
    }
    for (name, bytes) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn checksum(bytes: &[u8]) -> String {
    use md5::{Digest as _, Md5};
    Md5::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The start command names this plate and carries the checksum of its G-code.
fn assert_started_plate(command: &serde_json::Value, plate: u32, gcode: &str) {
    assert_eq!(
        command["print"]["param"],
        format!("Metadata/plate_{plate}.gcode")
    );
    assert_eq!(command["print"]["md5"], checksum(gcode.as_bytes()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chosen_plate_is_read_and_started() {
    let c = Control::new().await;
    // Only plate 2 fits the nozzle and uses a filament the file lists.
    let bytes = plates_3mf(&[(1, "0.8", 1), (2, "0.4", 0), (3, "0.8", 0)]);
    let length = bytes.len();
    let (status, reply) = upload(&c.app, "model/3mf", "name=a.3mf&plate=1", bytes.clone()).await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply["error"]
        .as_str()
        .unwrap()
        .contains("Plate tool selection exceeds"));
    let (status, job) = upload(&c.app, "model/3mf", "name=a.3mf&plate=2", bytes).await;
    assert_eq!(status, 201, "{job}");
    assert_eq!(job["estimate"]["seconds"], 120);
    let note = job["estimate"]["note"].as_str().unwrap();
    assert!(
        note.contains("3 sliced plates; only plate 2 is printed."),
        "{note}"
    );
    let id = job["id"].as_str().unwrap();
    let response = c
        .app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/jobs/{id}/preview.png"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let preview = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(&preview[..], [PNG, b"2"].concat());
    c.clear().await.unwrap();
    let started = c.machine("start", Some(id)).await.unwrap();
    assert_eq!(started["state"], "printing");
    let commands = c.fake.commands.lock().await.clone();
    assert_eq!(commands.len(), 1);
    assert_started_plate(&commands[0], 2, &plate_gcode(2, "0.4", 0));
    // The whole file is sent as it was.
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), length);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_plate_is_used_whatever_its_number() {
    let c = Control::new().await;
    let bytes = plates_3mf(&[(3, "0.4", 0)]);
    let (status, job) = upload(&c.app, "model/3mf", "name=a.gcode.3mf", bytes).await;
    assert_eq!(status, 201, "{job}");
    let note = job["estimate"]["note"].as_str().unwrap();
    assert!(note.contains("one sliced plate, plate 3"), "{note}");
    c.clear().await.unwrap();
    c.machine("start", job["id"].as_str()).await.unwrap();
    let commands = c.fake.commands.lock().await.clone();
    assert_started_plate(&commands[0], 3, &plate_gcode(3, "0.4", 0));
    // The multipart form takes the plate too.
    let mut body =
        b"--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.3mf\"\r\n\r\n"
            .to_vec();
    body.extend(plates_3mf(&[(1, "0.4", 0), (2, "0.4", 0)]));
    body.extend(b"\r\n--b\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\nbambu");
    body.extend(b"\r\n--b\r\nContent-Disposition: form-data; name=\"plate\"\r\n\r\n2\r\n--b--\r\n");
    let response = c
        .app
        .clone()
        .oneshot(
            Request::post("/api/v1/jobs")
                .header("Content-Type", "multipart/form-data; boundary=b")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let job: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let note = job["estimate"]["note"].as_str().unwrap();
    assert!(note.contains("only plate 2 is printed."), "{note}");
}

/// A new service on the saved jobs, once the fake printer reports that it is idle again.
async fn restarted(c: &Control, saved: &std::path::Path) -> Printers {
    let printers = Printers::new(copy_config(&c.config)).unwrap();
    printers.restore(saved).await.unwrap();
    printers.printers().await.unwrap();
    c.fake
        .reports
        .send(json!({"print":{"gcode_state":"IDLE","print_error":0}}))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while printers.printer("bambu").await.unwrap().state != PrinterState::Idle {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    printers
}

/// The plate stays with a job and its copies in the saved state. A job saved by an earlier
/// version has no plate and means plate 1. A plate that the file lacks is never started.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_plate_survives_copies_and_restarts() {
    let c = Control::new().await;
    let bytes = plates_3mf(&[(1, "0.4", 0), (2, "0.4", 0)]);
    let (status, two) = upload(&c.app, "model/3mf", "name=a.3mf&plate=2", bytes.clone()).await;
    assert_eq!(status, 201, "{two}");
    let (status, one) = upload(&c.app, "model/3mf", "name=a.3mf&plate=1", bytes).await;
    assert_eq!(status, 201, "{one}");
    let (two, one) = (two["id"].as_str().unwrap(), one["id"].as_str().unwrap());
    let copy = dutchman_print::new_job_id().unwrap();
    c.backend
        .copy_job(two, std::slice::from_ref(&copy))
        .await
        .unwrap();
    let path = c.dir.path().join("saved.json");
    c.backend.save(&path).await.unwrap();
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved[copy.as_str()]["plate"], 2);
    // Plate 1 is left out, as in jobs saved by earlier versions, and still starts plate 1 below.
    assert!(saved[one].is_object() && saved[one].get("plate").is_none());
    saved[two]["plate"] = json!(3);
    std::fs::write(&path, saved.to_string()).unwrap();
    c.backend.shutdown().await.unwrap();

    for (id, plate) in [(copy.as_str(), 2), (one, 1)] {
        let restarted = restarted(&c, &path).await;
        let count = c.fake.commands.lock().await.len();
        restarted.start(id).await.unwrap();
        let commands = c.fake.commands.lock().await.clone();
        assert_eq!(commands.len(), count + 1);
        assert_started_plate(&commands[count], plate, &plate_gcode(plate, "0.4", 0));
        restarted.shutdown().await.unwrap();
    }
    let restarted = restarted(&c, &path).await;
    let count = c.fake.commands.lock().await.len();
    let received = c.ftps.received.swap(0, Ordering::SeqCst);
    assert!(received > 0);
    assert!(restarted.start(two).await.is_err());
    assert_eq!(c.fake.commands.lock().await.len(), count);
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    restarted.shutdown().await.unwrap();
}

/// The FTPS connection is opened only for the upload, after the stored file was read and
/// checked. Rewriting the file then changes neither what is sent nor what is started.
#[tokio::test(flavor = "multi_thread")]
async fn a_sliced_3mf_is_sent_as_it_was_checked() {
    let mut c = Control::new().await;
    // Comments with accents reach the printer as they were.
    let gcode = "; nozzle_diameter = 0.4\n; filament = Wei\u{df} 210 \u{b0}C\nG1 X0\n";
    let archive = |gcode: &str| {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in [
            ("3D/3dmodel.model", "<model/>"),
            (
                "Metadata/project_settings.config",
                "{\"filament_type\":[\"PLA\"]}",
            ),
            ("Metadata/plate_2.gcode", gcode),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let bytes = archive(gcode);
    let changed = archive(&gcode.replace("X0", "X9"));
    let (status, job) = upload(&c.app, "model/3mf", "name=a.3mf", bytes.clone()).await;
    assert_eq!(status, 201, "{job}");
    let id = job["id"].as_str().unwrap();
    let saved = c.dir.path().join("saved.json");
    c.backend.save(&saved).await.unwrap();
    let jobs: serde_json::Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    let file = std::path::PathBuf::from(jobs[id]["path"].as_str().unwrap());
    c.backend.shutdown().await.unwrap();

    let printer = c.ftps.config.ftps_port.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    c.config.printers[0].ftps_port = Some(listener.local_addr().unwrap().port());
    let swapped = file.clone();
    tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        std::fs::write(swapped, changed).unwrap();
        let mut server = tokio::net::TcpStream::connect(("127.0.0.1", printer))
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    });
    let restarted = restarted(&c, &saved).await;
    restarted.start(id).await.unwrap();
    assert_ne!(
        std::fs::read(&file).unwrap(),
        bytes,
        "The file was not rewritten"
    );
    assert_eq!(*c.ftps.contents.lock().unwrap(), bytes);
    let commands = c.fake.commands.lock().await.clone();
    assert_eq!(commands.len(), 1);
    assert_started_plate(&commands[0], 2, gcode);
    restarted.shutdown().await.unwrap();
}

/// A sliced job saved for one model is not started once the model or `sliced_for` differs.
#[tokio::test(flavor = "multi_thread")]
async fn a_sliced_3mf_is_refused_when_the_printer_setup_changed_after_review() {
    let mut c = Control::new().await;
    let bytes = sliced_3mf(&[1], "0.4", "PLA");
    let (status, job) = upload(&c.app, "model/3mf", "name=a.3mf", bytes).await;
    assert_eq!(status, 201, "{job}");
    let saved = c.dir.path().join("saved.json");
    c.backend.save(&saved).await.unwrap();
    c.backend.shutdown().await.unwrap();
    c.config.printers[0].sliced_for.push("Another".into());
    let restarted = restarted(&c, &saved).await;
    let error = restarted
        .start(job["id"].as_str().unwrap())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("profiles changed"), "{error}");
    assert!(c.fake.commands.lock().await.is_empty());
    assert_eq!(c.ftps.received.load(Ordering::SeqCst), 0);
    restarted.shutdown().await.unwrap();
}

/// A second printer with its own mock gets the plate that was chosen for the first one.
#[tokio::test(flavor = "multi_thread")]
async fn a_sliced_3mf_for_any_printer_keeps_its_plate() {
    let (first, second) = (Control::new().await, Control::new().await);
    let mut config = copy_config(&first.config);
    let mut other = copy_config(&second.config).printers.remove(0);
    other.id = "second".into();
    config.printers.push(other);
    for printer in &mut config.printers {
        // What a Bambu does not report, and what makes the two identical.
        printer.build_volume = Some(vec![256.0, 256.0, 256.0]);
        printer.setup = Some("shelf".into());
        printer.nozzle_type = Some("brass".into());
        printer.plate_type = Some("Textured PEI Plate".into());
    }
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(Printers::new(config).unwrap()), settings);
    let post = |path: String, body: serde_json::Value| {
        let app = app.clone();
        async move {
            let request = Request::post(path)
                .header("Content-Type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    dutchman_print::new_job_id().unwrap().repeat(2),
                )
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap();
            let reply: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            assert!((200..300).contains(&status), "{status} {reply}");
            reply
        }
    };
    let bytes = sliced_3mf(&[1, 2], "0.4", "PLA");
    let mut entries = Vec::new();
    for bytes in [sliced_3mf(&[1, 2], "0.8", "PLA"), bytes] {
        let (status, job) = upload(&app, "model/3mf", "name=set.3mf&plate=2", bytes).await;
        assert_eq!(status, 201, "{job}");
        let body = json!({"job":job["id"],"target":"any"});
        entries.push(post("/api/v1/queue".into(), body).await);
    }
    let ask = json!({"action":"clear","printer":"second"});
    let asked = post("/api/v1/confirmations".into(), ask).await;
    let confirmed = json!({"confirmation":asked["id"]});
    post("/api/v1/printers/second/clear".into(), confirmed).await;
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/queue/proposals")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let proposals: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // The first entry needs another nozzle.
    assert_eq!(proposals[0]["printer"], serde_json::Value::Null);
    assert_eq!(proposals[1]["printer"], "second");
    let path = format!("/api/v1/queue/{}", entries[1]["id"].as_str().unwrap());
    let ask = json!({"printer":"second"});
    let asked = post(format!("{path}/confirmations"), ask).await;
    let question = asked["summary"].as_str().unwrap();
    assert!(question.contains("only plate 2"), "{question}");
    // Adding, matching, proposing, and reviewing send nothing to either printer.
    assert!(first.fake.commands.lock().await.is_empty());
    assert!(second.fake.commands.lock().await.is_empty());
    let confirmed = json!({"confirmation":asked["id"]});
    let job = post(format!("{path}/dispatch"), confirmed).await;
    assert_eq!(job["printer"], "second");
    let commands = second.fake.commands.lock().await.clone();
    assert_eq!(commands[0]["print"]["param"], "Metadata/plate_2.gcode");
    assert!(first.fake.commands.lock().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_reaches_a_job_with_a_serious_alert_but_not_a_finished_one() {
    let c = Control::new().await;
    let report = |state| json!({"print":{"gcode_state":state,"subtask_name":"External cube","gcode_start_time":123,"hms":[{"attr":256,"code":1}]}});
    c.report(report("FINISH")).await;
    assert_eq!(c.status().await.state, PrinterState::Error);
    let refusal = c.machine("stop", None).await.unwrap_err();
    assert!(
        refusal.contains("No print job is running on this printer. Nothing was sent."),
        "{refusal}"
    );
    assert!(c.fake.commands.lock().await.is_empty());
    c.report(report("RUNNING")).await;
    assert_eq!(c.status().await.state, PrinterState::Error);
    c.machine("stop", None).await.unwrap();
    let commands = c.fake.commands.lock().await;
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["print"]["command"], "stop");
}

/// The plate that is printed is compared, with lines counted in that plate's G-code.
#[tokio::test(flavor = "multi_thread")]
async fn the_chosen_plate_of_a_sliced_3mf_must_fit_the_build_volume() {
    let mut c = Control::new().await;
    let saved = c.dir.path().join("saved.json");
    c.backend.save(&saved).await.unwrap();
    c.backend.shutdown().await.unwrap();
    c.config.printers[0].build_volume = Some(vec![256.0, 256.0, 256.0]);
    let printers = restarted(&c, &saved).await;
    let plate = |x: u32| {
        format!("; printer_model = Example A9\n; nozzle_diameter = 0.4\nG28\nG90\nM83\nG1 X5 Y5 Z5\nG1 X{x} E3\n")
    };
    let bytes = {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in [
            ("3D/3dmodel.model", "<model/>".to_owned()),
            (
                "Metadata/project_settings.config",
                json!({ "filament_type": ["PLA"] }).to_string(),
            ),
            ("Metadata/plate_1.gcode", plate(400)),
            ("Metadata/plate_2.gcode", plate(200)),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let input = c.dir.path().join("volume.3mf");
    std::fs::write(&input, bytes).unwrap();
    let prepare = |id: &'static str, plate| {
        let options = Options {
            plate: Some(plate),
            ..Default::default()
        };
        printers.prepare(id, &input, "bambu", options)
    };
    let error = prepare("one", 1).await.unwrap_err().to_string();
    let expected = "Line 7 of the G-code extrudes at X 400 mm, but this printer's build volume ends at X 256 mm, so the file was not prepared.";
    assert!(error.starts_with(expected), "{error}");
    let note = prepare("two", 2).await.unwrap().note.unwrap();
    assert!(note.contains("fit this printer's build volume"), "{note}");
    assert!(note.contains("settings. Its material is"), "{note}");
    printers.shutdown().await.unwrap();
}

/// A real printer's refusal keeps the slicer's output private, but says what to do.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_slicer_refusal_says_what_to_do_without_its_output() {
    let c = Control::new().await;
    let script = c.dir.path().join("refusing-slicer");
    let text =
        "#!/bin/sh\necho '/private/path: no object is fully inside the print volume'; exit 206\n";
    let written = std::process::Command::new("sh")
        .args(["-c", "printf '%s' \"$1\" > \"$0\" && chmod 700 \"$0\""])
        .arg(&script)
        .arg(text)
        .status()
        .unwrap();
    assert!(written.success());
    let mut config = copy_config(&c.config);
    config.slicer.as_mut().unwrap().path = Some(script);
    let printers = Printers::new(config).unwrap();
    printers.printers().await.unwrap();
    let error = printers
        .prepare("big", &c.input, "bambu", Options::default())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("Cannot slice this job. No part fits completely inside the print volume."),
        "{error}"
    );
    assert!(!error.contains("private/path"), "{error}");
    printers.shutdown().await.unwrap();
}

/// Starts every plate of real OrcaSlicer files on the mock printer. See
/// scripts/try-real-orcaslicer.sh, which makes the files.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs files from a real slicer in DUTCHMAN_PRINT_REAL_ORCA_FILES"]
async fn real_orcaslicer_files_start_the_right_plate() {
    let folder = std::env::var_os("DUTCHMAN_PRINT_REAL_ORCA_FILES").unwrap();
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "3mf"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    for path in files {
        let bytes = std::fs::read(&path).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let mut read = |name: String| {
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut zip.by_name(&name).ok()?, &mut data).unwrap();
            Some(data)
        };
        let mut tried = 0;
        for plate in 1..=8 {
            let Some(gcode) = read(format!("Metadata/plate_{plate}.gcode")) else {
                continue;
            };
            tried += 1;
            let own = read(format!("Metadata/plate_{plate}.gcode.md5")).unwrap();
            let c = Control::new().await;
            let mut config = copy_config(&c.config);
            config.printers[0].sliced_for = vec!["Bambu Lab A1".into(), "Bambu Lab P1S".into()];
            let data_dir = c.dir.path().join("real");
            std::fs::create_dir(&data_dir).unwrap();
            let app = dutchman_print::router(
                Arc::new(Printers::new(config).unwrap()),
                dutchman_print::ServerConfig {
                    storage: dutchman_print::StorageConfig {
                        data_dir,
                        min_free: 0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            api_printer(&app).await;
            let query = format!("name=a.gcode.3mf&plate={plate}");
            let (status, job) = upload(&app, "model/3mf", &query, bytes.clone()).await;
            assert_eq!(status, 201, "{} plate {plate}: {job}", path.display());
            machine(&app, "clear", None).await.unwrap();
            let started = machine(&app, "start", job["id"].as_str()).await;
            assert!(
                started.is_ok(),
                "{} plate {plate}: {started:?}",
                path.display()
            );
            let commands = c.fake.commands.lock().await.clone();
            let print = &commands[0]["print"];
            assert_eq!(print["param"], format!("Metadata/plate_{plate}.gcode"));
            assert_eq!(print["md5"], checksum(&gcode));
            let own = String::from_utf8(own).unwrap();
            assert!(own.trim().eq_ignore_ascii_case(&checksum(&gcode)));
            eprintln!("{} plate {plate}: {}", path.display(), job["estimate"]);
        }
        assert!(tried > 0, "{}", path.display());
    }
}
