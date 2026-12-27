//! Exercise real service reads beside confirmed actions with damaged advisory storage.
use super::{client::Client, Snapshot};
use crate::{
    backend::{Backend as _, JobState, Options},
    care,
    simulated::{Simulated, WallClock},
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tower::ServiceExt as _;

async fn post(app: &axum::Router, uri: &str, body: Value, token: Option<&str>) -> Value {
    let mut request = axum::http::Request::post(uri).header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("Plugin-Confirmation", token);
    }
    let body = if body.is_null() {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from(body.to_string())
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(
        status.is_success(),
        "{status}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

fn hold_care(root: &Path) -> std::fs::File {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(0);
    }
    let held = options.open(root.join("care.lock")).unwrap();
    #[cfg(unix)]
    rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    held
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn care_damage_and_watch_reads_leave_confirmed_stop_and_cancel_available() {
    for action in ["stop", "cancel"] {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.toml");
        let config_text = "[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Example'\n[printers.file_setup]\nnozzle_diameter=0.4\nfilament_types=['PLA']\nfirmware_flavor='marlin'\n";
        std::fs::write(&config_path, config_text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let raw = Arc::new(
            Simulated::new(toml::from_str(config_text).unwrap(), Arc::new(WallClock)).unwrap(),
        );
        let mut config = crate::ServerConfig::default();
        config.storage.data_dir = root.path().into();
        let (app, safety) = crate::router_with_shutdown(raw.clone(), config);
        let watching = Arc::new(tokio::sync::Notify::new());
        let signal = watching.clone();
        let app = app.layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let signal = signal.clone();
                async move {
                    if request.uri().path() == "/api/v1/printers" {
                        signal.notify_one();
                    }
                    next.run(request).await
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let service = tokio::spawn({
            let app = app.clone();
            async move { axum::serve(listener, app).await.unwrap() }
        });
        let client = Client::new(&format!("http://{address}"), "dutchman").unwrap();
        // Finish service initialization before preparing the tracked execution.
        let first = client.snapshot(&Snapshot::default(), None).await;
        assert!(first.fresh && first.queue_fresh && first.history_fresh);
        watching.notified().await;
        care::add(
            root.path(),
            care::Add {
                printer: "bench".into(),
                name: "Inspect nozzle".into(),
                hours: Some(1.0),
                days: None,
                grams: None,
                note: String::new(),
            },
        )
        .await
        .unwrap();
        let id = "a".repeat(32);
        let model = root.path().join("part.3mf");
        std::fs::write(&model, b"invented model").unwrap();
        safety
            .prepare(&id, &model, "bench", Options::default())
            .await
            .unwrap();
        safety.clear("bench").await.unwrap();
        safety.start(&id).await.unwrap();
        safety.flush_history().await;

        let held = hold_care(root.path());
        let damaged = "{damaged care with a private note";
        std::fs::write(root.path().join("care.json"), damaged).unwrap();
        let reader = tokio::spawn(async move { client.snapshot(&first, None).await });
        tokio::time::timeout(Duration::from_secs(4), watching.notified())
            .await
            .unwrap();
        assert!(
            !reader.is_finished(),
            "Watch should be waiting for the care read."
        );
        let flags = crate::doctor::Flags {
            listen: None,
            ..Default::default()
        };
        let control = async {
            let challenge = post(&app, "/api/v1/confirmations", json!({
                "action": action, "printer": "bench", "job": if action == "cancel" { Some(&id) } else { None }
            }), None).await;
            let path = if action == "stop" {
                "/api/v1/printers/bench/stop".to_owned()
            } else {
                format!("/api/v1/jobs/{id}/cancel")
            };
            let uri = format!("{path}?confirmation={}", challenge["id"].as_str().unwrap());
            let token = crate::new_job_id().unwrap().repeat(2);
            post(&app, &uri, Value::Null, Some(&token)).await
        };
        let (job, report) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(
                control,
                crate::doctor::run(&flags, &config_path, root.path())
            )
        })
        .await
        .unwrap();
        assert_eq!(
            job["state"],
            if action == "stop" {
                "idle"
            } else {
                "cancelled"
            }
        );
        assert_eq!(raw.job(&id).await.unwrap().state, JobState::Cancelled);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.name == "data-folder.care"
                    && c.result == crate::doctor::ResultKind::Broken)
        );
        assert!(!report.text().contains("private note"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("care.json")).unwrap(),
            damaged
        );
        drop(held);
        let snapshot = tokio::time::timeout(Duration::from_secs(4), reader)
            .await
            .unwrap()
            .unwrap();
        assert!(snapshot.fresh && snapshot.queue_fresh && snapshot.history_fresh);
        safety.flush_history().await;
        service.abort();
    }
}
