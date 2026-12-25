//! Public clients and OpenAPI against this repository's simulated backend only.
#![allow(clippy::unwrap_used, clippy::panic)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::{http::StatusCode, routing::post, Json, Router};
use dutchman_print::simulated::{Simulated, WallClock};
use dutchman_print::{router, ServerConfig};
use serde_json::Value;
use tokio::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

async fn run(program: &str, arguments: &[&str]) {
    let output = tokio::time::timeout(
        Duration::from_secs(90),
        Command::new(program)
            .args(arguments)
            .current_dir(root())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap_or_else(|_| panic!("{program} exceeded the client test deadline"))
    .unwrap_or_else(|e| panic!("Install {program} to run the API client tests: {e}"));
    assert!(
        output.status.success(),
        "{program} {arguments:?}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn openapi_matches_route_tables_and_client_safety_checks() {
    run("python3", &["scripts/check-openapi.py"]).await;
    run(
        "python3",
        &[
            "-m",
            "unittest",
            "discover",
            "-s",
            "clients/tests",
            "-p",
            "test_python.py",
        ],
    )
    .await;
    run("node", &["--test", "clients/tests/javascript.test.mjs"]).await;
}

#[tokio::test]
async fn clients_and_six_examples_use_simulated_service_answers() {
    let scratch = root().join(".lane");
    std::fs::create_dir_all(&scratch).unwrap();
    let dir = tempfile::tempdir_in(scratch).unwrap();
    let config = toml::from_str(
        "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\n\
         [[printers]]\nid='outside'\nname='Outside'\nmodel='Synthetic'\nexternal_job='outside.gcode'\n\
         [slicer_upload]\nenabled=true\n[slicer_upload.keys]\ndemo='synthetic-upload-key'\n",
    )
    .unwrap();
    let clock = Arc::new(WallClock);
    let mut settings = ServerConfig {
        clock: clock.clone(),
        slicer_upload: dutchman_print::slicer_upload::Keys::new(&config),
        ..Default::default()
    };
    settings.storage.data_dir = dir.path().to_path_buf();
    settings.storage.min_free = 0;
    let backend = Simulated::new(config, clock).unwrap();
    let app = router(Arc::new(backend), settings);
    // A synthetic webhook outside the API under test. Validate what the example posts.
    let hook = Router::new().route(
        "/completed",
        post(|Json(event): Json<Value>| async move {
            assert_eq!(event.get("state").and_then(Value::as_str), Some("done"));
            assert_eq!(event.get("printer").and_then(Value::as_str), Some("demo"));
            StatusCode::NO_CONTENT
        }),
    );
    // Compose a test-only outer router; production route declarations are unchanged.
    let app = hook.fallback_service(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    run("python3", &["clients/tests/simulated.py", &base]).await;
    run("node", &["clients/tests/simulated.mjs", &base]).await;
    service.abort();
}
