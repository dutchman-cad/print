//! Synthetic models and the simulated backend only. No sockets or printers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use dutchman_print::{
    backend::Backend as _,
    config::Config,
    kept_files::Store,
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

const CONFIG: &str = "[backend]\nkind='simulated'\n[history]\nkeep_files_gb=5\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n[[printers]]\nid='second'\nname='Second'\nmodel='Example'\n";
#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
struct Farm {
    app: Router,
    safety: Arc<dutchman_print::safety::Safety>,
    clock: Arc<TestClock>,
    store: Store,
}
impl Farm {
    fn new(data: &Path) -> Self {
        let config: Config = toml::from_str(CONFIG).unwrap();
        let clock = Arc::new(TestClock::default());
        let backend = Simulated::new(config.clone(), clock.clone()).unwrap();
        let store = Store::new(data, config);
        let mut settings = ServerConfig {
            clock: clock.clone(),
            kept_files: Some(store.clone()),
            ..Default::default()
        };
        settings.storage.data_dir = data.into();
        settings.storage.min_free = 0;
        let (app, safety) = dutchman_print::router_with_shutdown(Arc::new(backend), settings);
        Self {
            app,
            safety,
            clock,
            store,
        }
    }
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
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
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(
            Request::post(path)
                .header("content-type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    dutchman_print::new_job_id().unwrap().repeat(2),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }
    async fn get(&self, path: &str) -> Value {
        let (status, value) = self
            .send(Request::get(path).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        value
    }
    async fn clear(&self, printer: &str) {
        let (status, c) = self
            .post(
                "/api/v1/confirmations",
                json!({"action":"clear","printer":printer}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        let (status, v) = self
            .post(
                &format!("/api/v1/printers/{printer}/clear"),
                json!({"confirmation":c["id"]}),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{v}");
    }
    async fn upload(&self) -> String {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<model/>").unwrap();
        let (status, job) = self
            .send(
                Request::post("/api/v1/jobs?printer=demo&name=Bracket")
                    .header("content-type", "model/3mf")
                    .body(Body::from(zip.finish().unwrap().into_inner()))
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{job}");
        job["id"].as_str().unwrap().into()
    }
    async fn start(&self, id: &str, printer: &str) -> Value {
        self.clear(printer).await;
        let (status, c) = self
            .post(
                "/api/v1/confirmations",
                json!({"action":"start","printer":printer,"job":id}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        let (status, job) = self
            .post(
                &format!("/api/v1/jobs/{id}/start"),
                json!({"confirmation":c["id"]}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{job}");
        c
    }
    async fn finish(&self, id: &str) {
        self.clock.0.fetch_add(1_000_000, Ordering::SeqCst);
        let job = self.get(&format!("/api/v1/jobs/{id}")).await;
        assert_eq!(job["state"], "done", "{job}");
        self.safety.flush_history().await;
        self.store.flush().await;
    }
}
#[tokio::test]
async fn print_again_finished_job_has_fresh_review_and_refuses_the_old_confirmation() {
    let data = tempfile::tempdir().unwrap();
    let farm = Farm::new(data.path());
    let original = farm.upload().await;
    let old = farm.start(&original, "demo").await;
    farm.finish(&original).await;
    let history = farm.get("/api/v1/history").await;
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["job_id"] == original && r["can_repeat"] == true),
        "{history}"
    );
    let (status, repeated) = farm
        .post(&format!("/api/v1/history/{original}/again"), json!({}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{repeated}");
    assert_ne!(repeated["id"], original);
    assert_eq!(repeated["state"], "ready");
    assert!(repeated["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("Review this new job"));
    let id = repeated["id"].as_str().unwrap();
    let (status, refused) = farm
        .post(
            &format!("/api/v1/jobs/{id}/start"),
            json!({"confirmation":old["id"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["sent"], false, "{refused}");
    let waiting = farm.get(&format!("/api/v1/jobs/{id}")).await;
    assert_eq!(waiting["state"], "ready", "{waiting}");
    farm.start(id, "demo").await;
}
#[tokio::test]
async fn print_again_another_printer_and_queue_copies_get_new_jobs_without_starting() {
    let data = tempfile::tempdir().unwrap();
    let farm = Farm::new(data.path());
    let original = farm.upload().await;
    farm.start(&original, "demo").await;
    farm.finish(&original).await;
    let path = format!("/api/v1/history/{original}/again");
    let (status, repeated) = farm.post(&path, json!({"printer":"second"})).await;
    assert_eq!(status, StatusCode::CREATED, "{repeated}");
    assert_eq!(repeated["printer"], "second");
    assert!(repeated["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("printer configuration"));
    let (status, queued) = farm
        .post(&path, json!({"printer":"second","copies":3,"queue":true}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{queued}");
    let entries = queued.as_array().unwrap();
    assert_eq!(entries.len(), 3);
    let mut ids = std::collections::BTreeSet::new();
    for entry in entries {
        let id = entry["job"].as_str().unwrap();
        assert!(ids.insert(id));
        assert_ne!(id, original);
        let job = farm.get(&format!("/api/v1/jobs/{id}")).await;
        assert_eq!(job["state"], "ready");
        assert_eq!(job["printer"], "second");
    }
    assert_eq!(
        farm.get("/api/v1/printers/second/check").await["reads"][0]["status"]["state"],
        "idle"
    );
    let (status, _) = farm.post(&path, json!({"copies":0})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = farm.post(&path, json!({"copies":101,"queue":true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
#[tokio::test]
async fn print_again_corrupt_cache_and_failed_copy_never_block_start_or_stop() {
    let data = tempfile::tempdir().unwrap();
    let farm = Farm::new(data.path());
    let original = farm.upload().await;
    // Inject a destination write failure without exhausting a shared filesystem.
    std::fs::write(data.path().join("kept-files/index.json"), b"broken").unwrap();
    farm.start(&original, "demo").await;
    farm.store.flush().await;
    let (status, c) = farm
        .post(
            "/api/v1/confirmations",
            json!({"action":"stop","printer":"demo"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{c}");
    let (status, stopped) = farm
        .post(
            "/api/v1/printers/demo/stop",
            json!({"confirmation":c["id"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["state"], "idle");
    farm.safety.shutdown().await.unwrap();
}

#[tokio::test]
async fn print_again_routes_refuse_unauthenticated_cross_origin_and_large_requests() {
    let data = tempfile::tempdir().unwrap();
    let config: Config = toml::from_str(CONFIG).unwrap();
    let backend = Simulated::new(config.clone(), Arc::new(TestClock::default())).unwrap();
    let mut settings = ServerConfig {
        login: Some(("user".into(), "test-password".into())),
        kept_files: Some(Store::new(data.path(), config)),
        ..Default::default()
    };
    settings.storage.data_dir = data.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(Arc::new(backend), settings);
    let path = format!("/api/v1/history/{}/again", "a".repeat(32));
    let response = app
        .oneshot(
            Request::post(&path)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let farm = Farm::new(data.path());
    let (status, _) = farm
        .send(
            Request::post(&path)
                .header("origin", "http://example.invalid")
                .header("host", "localhost")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = farm
        .send(
            Request::post(&path)
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    "{{\"printer\":\"{}\"}}",
                    "a".repeat(4096)
                )))
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn print_again_queued_copies_start_after_cache_removal_and_survive_restart() {
    let data = tempfile::tempdir().unwrap();
    let farm = Farm::new(data.path());
    let original = farm.upload().await;
    farm.start(&original, "demo").await;
    farm.finish(&original).await;
    farm.safety.shutdown().await.unwrap();
    drop(farm);
    let farm = Farm::new(data.path());
    let (status, entries) = farm
        .post(
            &format!("/api/v1/history/{original}/again"),
            json!({"queue":true,"printer":"second","copies":2}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{entries}");
    farm.store.remove(None).await.unwrap();
    let history = farm.get("/api/v1/history").await;
    let record = history
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"] == original)
        .unwrap();
    assert_eq!(record["can_repeat"], false);
    assert!(record["repeat_reason"]
        .as_str()
        .unwrap()
        .contains("removed by request"));
    // Printing a copy keeps the file again, so the history is read before that.
    farm.clear("second").await;
    let entry = entries[0]["id"].as_str().unwrap();
    let (status, confirmation) = farm
        .post(
            &format!("/api/v1/queue/{entry}/confirmations"),
            json!({"printer":"second"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{confirmation}");
    let (status, job) = farm
        .post(
            &format!("/api/v1/queue/{entry}/dispatch"),
            json!({"confirmation":confirmation["id"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "printing");
    farm.safety.shutdown().await.unwrap();
}

#[tokio::test]
async fn print_again_kept_files_cli_lists_private_copies_and_requires_removal_confirmation() {
    let data = tempfile::tempdir().unwrap();
    let farm = Farm::new(data.path());
    let original = farm.upload().await;
    farm.start(&original, "demo").await;
    farm.finish(&original).await;
    let path = data.path().join("config.toml");
    std::fs::write(&path, CONFIG).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(data.path())
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let listed = run(&["kept-files", "--json"]);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let files: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(files.as_array().unwrap().len(), 1);
    assert!(files[0]["size"].as_u64().unwrap() > 0);
    assert!(files[0]["last_use"].is_u64());
    let refused = run(&["kept-files", "remove", "--all"]);
    assert!(!refused.status.success());
    assert_eq!(farm.store.list().await.unwrap().len(), 1);
    let removed = run(&["kept-files", "remove", "--all", "--yes"]);
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(farm.store.list().await.unwrap().is_empty());
    farm.safety.shutdown().await.unwrap();
}
