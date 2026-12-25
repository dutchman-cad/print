//! Synthetic manifests and simulated printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use dutchman_print::{
    projects, router,
    simulated::{Clock, Simulated},
    ServerConfig,
};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use std::{
    io::{Cursor, Write as _},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt as _;

const CONFIG: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n[[printers]]\nid='bad'\nname='Bad'\nmodel='Example'\nfail_after_seconds=1\n";
#[derive(Default)]
struct Time(AtomicU64);
impl Clock for Time {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
struct Farm {
    app: Router,
    clock: Arc<Time>,
}
impl Farm {
    /// The project files sit beside the data folder.
    fn new(data: &Path, clock: Arc<Time>) -> Self {
        Self::with_folder(data, clock, data.parent().map(Into::into))
    }
    fn with_folder(data: &Path, clock: Arc<Time>, folder: Option<std::path::PathBuf>) -> Self {
        let backend = Simulated::new(toml::from_str(CONFIG).unwrap(), clock.clone()).unwrap();
        let mut config = ServerConfig {
            clock: clock.clone(),
            projects_folder: folder,
            ..Default::default()
        };
        config.storage.data_dir = data.into();
        config.storage.min_free = 0;
        Self {
            app: router(Arc::new(backend), config),
            clock,
        }
    }
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("Plugin-Confirmation", "a".repeat(64))
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            },
        )
    }
    async fn get(&self, path: &str) -> Value {
        let (s, v) = self.send("GET", path, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
    async fn add(&self, path: &Path) -> String {
        let (s, v) = self
            .send("POST", "/api/v1/projects", json!({"file":path}))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().into()
    }
    async fn show(&self, id: &str) -> Value {
        self.get(&format!("/api/v1/projects/{id}")).await
    }
    async fn queue(&self, id: &str, body: Value) -> Value {
        let (s, v) = self
            .send("POST", &format!("/api/v1/projects/{id}/queue"), body)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
    async fn action(&self, printer: &str, action: &str) {
        let (s, c) = self
            .send(
                "POST",
                "/api/v1/confirmations",
                json!({"printer":printer,"action":action}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{c}");
        let (s, v) = self
            .send(
                "POST",
                &format!("/api/v1/printers/{printer}/{action}"),
                json!({"confirmation":c["id"]}),
            )
            .await;
        assert!(s.is_success(), "{v}");
    }
    async fn dispatch(&self, entry: &Value, printer: &str) -> Value {
        self.action(printer, "clear").await;
        let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
        let (s, c) = self
            .send(
                "POST",
                &format!("{path}/confirmations"),
                json!({"printer":printer}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{c}");
        let (s, v) = self
            .send(
                "POST",
                &format!("{path}/dispatch"),
                json!({"confirmation":c["id"]}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
    fn advance(&self, seconds: u64) {
        self.clock.0.fetch_add(seconds, Ordering::SeqCst);
    }
}
fn model(path: &Path, text: &str) {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in [("3D/demo.model", text), ("[Content_Types].xml", "<Types/>")] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    std::fs::write(path, zip.finish().unwrap().into_inner()).unwrap();
}
fn manifest(folder: &Path, parts: usize, count: u32, printer: &str) -> std::path::PathBuf {
    model(&folder.join("part.3mf"), "<model/>");
    let file = folder.join("project.toml");
    let mut text = "name='Assembly'\n".to_owned();
    for _ in 0..parts {
        text.push_str(&format!("[[parts]]\nfile='part.3mf'\ncount={count}\nmaterial='PLA'\nprinter='{printer}'\nnote='Synthetic'\n"));
    }
    std::fs::write(&file, text).unwrap();
    file
}
#[test]
fn check_names_each_problem_and_its_line_and_resolves_paths() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 1, "demo");
    let report = projects::check(&file);
    assert!(report.valid, "{:?}", report.issues);
    assert_eq!(
        report.project.unwrap().parts[0].file,
        dir.path().join("part.3mf")
    );
    std::fs::write(
        &file,
        "name=''\n[[parts]]\nfile='absent.stl'\ncount=0\nmaterial=''\n",
    )
    .unwrap();
    let report = projects::check(&file);
    assert!(!report.valid);
    for line in [1, 3, 4, 5] {
        assert!(
            report.issues.iter().any(|i| i.line == line),
            "{:?}",
            report.issues
        );
    }
    std::fs::write(&file, "name = [\n").unwrap();
    assert!(!projects::check(&file).valid);
}
#[tokio::test]
async fn project_lifecycle_counts_once_and_survives_restart_and_manual_correction() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = manifest(dir.path(), 1, 2, "demo");
    let clock = Arc::default();
    let farm = Farm::new(&data, clock);
    let id = farm.add(&file).await;
    let queued = farm.queue(&id, json!({"part":1,"count":1})).await;
    assert_eq!(farm.show(&id).await["parts"][0]["queued"], 1);
    let job = farm.dispatch(&queued["queued"][0], "demo").await;
    assert_eq!(farm.show(&id).await["parts"][0]["printing"], 1);
    farm.advance(120);
    farm.get(&format!("/api/v1/jobs/{}", job["id"].as_str().unwrap()))
        .await;
    for _ in 0..2 {
        assert_eq!(farm.show(&id).await["parts"][0]["printed"], 1);
    }
    let clock = farm.clock.clone();
    drop(farm);
    let farm = Farm::new(&data, clock);
    assert_eq!(farm.show(&id).await["parts"][0]["printed"], 1);
    let (s, v) = farm
        .send(
            "POST",
            &format!("/api/v1/projects/{id}/parts/1/mark"),
            json!({"printed":0}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(farm.show(&id).await["parts"][0]["printed"], 0);
    let queued = farm.queue(&id, json!({"part":1,"count":1})).await;
    farm.dispatch(&queued["queued"][0], "demo").await;
    farm.advance(120);
    assert_eq!(farm.show(&id).await["parts"][0]["printed"], 1);
    let queued = farm.queue(&id, json!({"part":1,"count":1})).await;
    farm.dispatch(&queued["queued"][0], "demo").await;
    farm.advance(120);
    let shown = farm.show(&id).await;
    assert_eq!(shown["parts"][0]["printed"], 2);
    assert_eq!(shown["parts"][0]["missing"], 0);
    assert!(farm.queue(&id, json!({})).await["queued"]
        .as_array()
        .unwrap()
        .is_empty());
}
#[tokio::test]
async fn failed_and_stopped_jobs_do_not_count_and_same_file_projects_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 2, "bad");
    let farm = Farm::new(&dir.path().join("data"), Arc::default());
    let first = farm.add(&file).await;
    let second = farm.add(&file).await;
    let queued = farm.queue(&first, json!({"part":1,"count":1})).await;
    farm.dispatch(&queued["queued"][0], "bad").await;
    farm.advance(2);
    let shown = farm.show(&first).await;
    assert_eq!(shown["parts"][0]["printed"], 0);
    assert_eq!(shown["parts"][0]["failed"], 1);
    assert_eq!(shown["parts"][0]["missing"], 2);
    let queued = farm.queue(&first, json!({"part":1,"count":1})).await;
    farm.dispatch(&queued["queued"][0], "bad").await;
    farm.action("bad", "stop").await;
    assert_eq!(farm.show(&first).await["parts"][0]["printed"], 0);
    assert_eq!(farm.show(&second).await["parts"][0]["missing"], 2);
}
#[tokio::test]
async fn changed_file_requires_exact_hash_approval_and_missing_file_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 2, "demo");
    let farm = Farm::new(&dir.path().join("data"), Arc::default());
    let id = farm.add(&file).await;
    let queued = farm.queue(&id, json!({"part":1,"count":1})).await;
    farm.dispatch(&queued["queued"][0], "demo").await;
    farm.advance(120);
    assert_eq!(farm.show(&id).await["parts"][0]["printed"], 1);
    model(&dir.path().join("part.3mf"), "<model unit='millimeter'/>");
    let shown = farm.show(&id).await;
    assert_eq!(shown["parts"][0]["changed"], true);
    assert_eq!(shown["parts"][0]["old_version_printed"], 1);
    let path = format!("/api/v1/projects/{id}/queue");
    assert_eq!(
        farm.send("POST", &path, json!({})).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        farm.send("POST", &path, json!({"accept_hashes":{"1":"outdated"}}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    farm.queue(
        &id,
        json!({"accept_hashes":{"1":shown["parts"][0]["current_hash"]}}),
    )
    .await;
    std::fs::rename(dir.path().join("part.3mf"), dir.path().join("moved.3mf")).unwrap();
    let shown = farm.show(&id).await;
    assert!(shown["parts"][0]["file_problem"].is_string());
    farm.send(
        "POST",
        &format!("/api/v1/projects/{id}/parts/1/mark"),
        json!({"printed":0}),
    )
    .await;
    assert_eq!(
        farm.send("POST", &path, json!({"part":1,"count":1}))
            .await
            .0,
        StatusCode::CONFLICT
    );
}
#[tokio::test]
async fn removal_and_damaged_project_files_never_block_stop_or_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = manifest(dir.path(), 1, 2, "demo");
    let farm = Farm::new(&data, Arc::default());
    let id = farm.add(&file).await;
    let queued = farm.queue(&id, json!({})).await;
    farm.dispatch(&queued["queued"][0], "demo").await;
    assert_eq!(
        farm.send("DELETE", &format!("/api/v1/projects/{id}"), Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 1);
    assert_eq!(farm.show(&id).await["removed"], true);
    assert_eq!(
        farm.send("POST", &format!("/api/v1/projects/{id}/queue"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    std::fs::write(
        data.join("projects").join(format!("{id}.json")),
        b"{damaged",
    )
    .unwrap();
    assert!(farm.get("/api/v1/projects").await[0]["error"].is_string());
    farm.action("demo", "stop").await;
    let job = &queued["queued"][1]["job"];
    let (s, c) = farm
        .send(
            "POST",
            "/api/v1/confirmations",
            json!({"action":"cancel","printer":"demo","job":job}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{c}");
    let (s, v) = farm
        .send(
            "POST",
            &format!("/api/v1/jobs/{}/cancel", job.as_str().unwrap()),
            json!({"confirmation":c["id"]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}
#[tokio::test]
async fn five_hundred_parts_are_bounded_and_unknown_fields_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 500, 1, "demo");
    let farm = Farm::new(&dir.path().join("data"), Arc::default());
    let id = farm.add(&file).await;
    assert_eq!(farm.show(&id).await["parts"].as_array().unwrap().len(), 500);
    assert_eq!(
        farm.send("POST", &format!("/api/v1/projects/{id}/queue"), json!({}))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    farm.queue(&id, json!({"part":500,"count":1})).await;
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 1);
    let file = manifest(dir.path(), 501, 1, "demo");
    assert!(!projects::check(&file).valid);
}
#[test]
fn new_folder_project_includes_each_sliced_plate_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plates.3mf");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in [
        "3D/demo.model",
        "Metadata/plate_2.gcode",
        "Metadata/plate_7.gcode",
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"synthetic").unwrap();
    }
    std::fs::write(file, zip.finish().unwrap().into_inner()).unwrap();
    let file = projects::new(dir.path()).unwrap();
    let report = projects::check(&file);
    assert!(report.valid, "{:?}", report.issues);
    let parts = report.project.unwrap().parts;
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].options.plate, Some(2));
    assert_eq!(parts[1].options.plate, Some(7));
    assert!(projects::new(dir.path()).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn any_printer_dispatch_binding_is_counted_after_queue_entry_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 1, "any");
    let farm = Farm::new(&dir.path().join("data"), Arc::default());
    let id = farm.add(&file).await;
    let queued = farm.queue(&id, json!({})).await;
    let original = queued["queued"][0]["job"].as_str().unwrap();
    let source = farm.get(&format!("/api/v1/jobs/{original}")).await;
    let printer = if source["printer"] == "demo" {
        "bad"
    } else {
        "demo"
    };
    // Give the first queue entry a fresh proposal for this printer by clearing only it.
    let job = farm.dispatch(&queued["queued"][0], printer).await;
    assert_ne!(job["id"], original);
    farm.advance(120);
    assert!(farm
        .get("/api/v1/queue")
        .await
        .as_array()
        .unwrap()
        .is_empty());
    let shown = farm.show(&id).await;
    assert_eq!(
        shown["parts"][0]["printed"].as_u64().unwrap()
            + shown["parts"][0]["failed"].as_u64().unwrap(),
        1
    );
    assert_eq!(farm.show(&id).await["parts"][0]["unresolved"], 0);
}

#[test]
fn check_cli_returns_one_json_document_and_nonzero_for_line_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 0, "demo");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(["project", "check"])
        .arg(file)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["valid"], false);
    assert!(report["issues"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["line"] == 4));
}

#[cfg(unix)]
#[test]
fn linked_and_oversize_manifests_are_refused_without_reading_them() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 1, "demo");
    let link = dir.path().join("link.toml");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(!projects::check(&link).valid);
    std::fs::File::create(&file)
        .unwrap()
        .set_len((1 << 20) + 1)
        .unwrap();
    assert!(!projects::check(&file).valid);
}

#[tokio::test]
async fn partial_preparation_failure_keeps_earlier_queue_links_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let file = manifest(dir.path(), 1, 1, "demo");
    std::fs::write(dir.path().join("invalid.3mf"), b"not a zip").unwrap();
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("[[parts]]\nfile='invalid.3mf'\ncount=1\nmaterial='PLA'\nprinter='demo'\nfuture_key='ignored'\n");
    std::fs::write(&file, text).unwrap();
    let data = dir.path().join("data");
    let farm = Farm::new(&data, Arc::default());
    let id = farm.add(&file).await;
    let path = format!("/api/v1/projects/{id}/queue");
    assert!(!farm.send("POST", &path, json!({})).await.0.is_success());
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 1);
    assert_eq!(farm.show(&id).await["parts"][0]["queued"], 1);
    assert!(!farm.send("POST", &path, json!({})).await.0.is_success());
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 1);
    let saved = data.join("projects").join(format!("{id}.json"));
    let mut project: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    project["future_field"] = json!({"ignored":true});
    std::fs::write(saved, project.to_string()).unwrap();
    assert_eq!(farm.show(&id).await["parts"][0]["queued"], 1);
}

fn saved(data: &Path) -> usize {
    std::fs::read_dir(data.join("projects")).map_or(0, |entries| {
        entries
            .filter(|e| e.as_ref().unwrap().path().is_file())
            .count()
    })
}

/// A request names a file by its path on the service's computer. Nobody who can only reach
/// the API may have other files there read, printed, or tested for existence.
#[tokio::test]
async fn the_service_reads_project_files_only_inside_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (inside, outside) = (dir.path().join("inside"), dir.path().join("outside"));
    std::fs::create_dir(&inside).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let other = manifest(&outside, 1, 1, "demo");
    let farm = Farm::with_folder(&data, Arc::default(), Some(inside.clone()));
    let mut paths = vec![
        other.clone(),
        inside.join("../outside/project.toml"),
        outside.join("nothing-here.toml"),
        inside.join("nothing-here.toml"),
        "project.toml".into(),
        "/".into(),
        "".into(),
    ];
    #[cfg(unix)]
    {
        // A linked folder leads out just the same.
        std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
        paths.push(inside.join("link/project.toml"));
    }
    for path in &paths {
        let body = json!({"file": path});
        let (status, check) = farm
            .send("POST", "/api/v1/projects/check", body.clone())
            .await;
        assert_eq!(status, StatusCode::OK, "{path:?}: {check}");
        assert_eq!(
            check,
            json!({"valid":false,"project":null,"issues":[{"line":1,"message":"Choose a file inside the projects folder that is set in the config of the service."}]}),
            "{path:?}"
        );
        let (status, _) = farm.send("POST", "/api/v1/projects", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path:?}");
    }
    // A manifest inside can't point out either, and a present and an absent file look alike.
    model(&inside.join("part.3mf"), "<model/>");
    let file = inside.join("project.toml");
    let mut answers = Vec::new();
    for part in [
        "../outside/part.3mf".to_owned(),
        "../outside/absent.3mf".to_owned(),
        outside.join("part.3mf").to_str().unwrap().to_owned(),
    ] {
        std::fs::write(
            &file,
            format!("name='Reach'\n[[parts]]\nfile='{part}'\ncount=1\nmaterial='PLA'\n"),
        )
        .unwrap();
        let (status, check) = farm
            .send("POST", "/api/v1/projects", json!({"file":file}))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{part}: {check}");
        answers.push(check["issues"].clone());
    }
    assert_eq!(answers[0].as_array().unwrap().len(), 1);
    assert_eq!(answers[0][0]["line"], 3);
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
    assert_eq!(saved(&data), 0);
}

/// The folder can change after a project was added, so every read checks again.
#[cfg(unix)]
#[tokio::test]
async fn a_part_that_later_leads_out_of_the_folder_is_not_read_or_queued() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (inside, outside) = (dir.path().join("inside"), dir.path().join("outside"));
    std::fs::create_dir_all(inside.join("models")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    model(&inside.join("models/part.3mf"), "<model/>");
    // The same bytes outside: only the place can refuse them, not the changed hash.
    model(&outside.join("part.3mf"), "<model/>");
    let file = inside.join("project.toml");
    std::fs::write(
        &file,
        "name='Later'\n[[parts]]\nfile='models/part.3mf'\ncount=1\nmaterial='PLA'\nprinter='demo'\n",
    )
    .unwrap();
    let farm = Farm::with_folder(&data, Arc::default(), Some(inside.clone()));
    let id = farm.add(&file).await;
    std::fs::remove_dir_all(inside.join("models")).unwrap();
    std::os::unix::fs::symlink(&outside, inside.join("models")).unwrap();
    let part = farm.show(&id).await["parts"][0].clone();
    assert!(part["current_hash"].is_null(), "{part}");
    assert!(part["file_problem"]
        .as_str()
        .unwrap()
        .contains("inside the projects folder"));
    let (status, body) = farm
        .send("POST", &format!("/api/v1/projects/{id}/queue"), json!({}))
        .await;
    assert_eq!(status, StatusCode::The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md.LICT, "{body}");
    assert!(farm
        .get("/api/v1/queue")
        .await
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn without_a_projects_folder_no_file_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = manifest(dir.path(), 1, 1, "demo");
    let id = Farm::new(&data, Arc::default()).add(&file).await;
    let farm = Farm::with_folder(&data, Arc::default(), None);
    for path in [
        "/api/v1/projects".to_owned(),
        "/api/v1/projects/check".to_owned(),
        format!("/api/v1/projects/{id}/queue"),
    ] {
        let (status, body) = farm.send("POST", &path, json!({"file":file})).await;
        assert_eq!(status, StatusCode::The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md.LICT, "{path}: {body}");
        assert!(body["error"].as_str().unwrap().contains("[projects]"));
    }
    // A project that is already there can still be read, corrected and removed.
    assert!(farm.show(&id).await["parts"][0]["current_hash"].is_null());
    let mark = format!("/api/v1/projects/{id}/parts/1/mark");
    assert_eq!(
        farm.send("POST", &mark, json!({"printed":1})).await.0,
        StatusCode::OK
    );
    assert_eq!(farm.show(&id).await["parts"][0]["printed"], 1);
}

#[test]
fn the_projects_folder_must_be_a_full_path() {
    let config = |text: &str| {
        dutchman_print::config::Config::from_text(
            &format!("[backend]\nkind='simulated'\n{text}"),
            None,
        )
    };
    let folder = std::env::temp_dir();
    let set = config(&format!(
        "[projects]\nfolder='{}'\n",
        folder.to_str().unwrap()
    ))
    .unwrap();
    assert_eq!(set.projects.folder, Some(folder));
    assert!(config("").unwrap().projects.folder.is_none());
    for wrong in ["folder='models'", "folder=''", "folder=1", "folders='/x'"] {
        assert_eq!(
            config(&format!("[projects]\n{wrong}\n")).err().unwrap(),
            "The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md."
        );
    }
}

#[tokio::test]
async fn removed_projects_make_room_and_reading_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = manifest(dir.path(), 1, 1, "demo");
    let farm = Farm::new(&data, Arc::default());
    let first = farm.add(&file).await;
    let record = |id: &str| data.join("projects").join(format!("{id}.json"));
    let text = std::fs::read_to_string(record(&first)).unwrap();
    for n in 1..100 {
        let id = format!("{n:032x}");
        std::fs::write(record(&id), text.replace(&first, &id)).unwrap();
    }
    let body = json!({"file":file});
    let (status, reply) = farm.send("POST", "/api/v1/projects", body.clone()).await;
    assert_eq!(status, StatusCode::The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md.LICT, "{reply}");
    let gone = farm
        .send("DELETE", &format!("/api/v1/projects/{first}"), Value::Null)
        .await;
    assert_eq!(gone.0, StatusCode::NO_CONTENT);
    // Space that a save would normalize away shows whether reading saved the record.
    let id = farm.add(&file).await;
    let spaced = std::fs::read_to_string(record(&id)).unwrap() + "\n";
    std::fs::write(record(&id), &spaced).unwrap();
    assert_eq!(
        farm.get("/api/v1/projects").await.as_array().unwrap().len(),
        100
    );
    farm.show(&id).await;
    assert_eq!(std::fs::read_to_string(record(&id)).unwrap(), spaced);
}
