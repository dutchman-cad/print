//! FIFO persistence faults against synthetic printer backends only.
#![allow(dead_code)]
use axum::{body::Body, http::Request, Router};
use dutchman_print::backend::Backend;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tower::ServiceExt as _;

// Release a blocking open even when an assertion unwinds the test.
pub(super) struct StalledSave(PathBuf);
impl StalledSave {
    pub(super) fn new(path: PathBuf) -> Self {
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        Self(path)
    }
}
impl Drop for StalledSave {
    fn drop(&mut self) {
        // Release the waiting save, then remove the file so a later save cannot stall on it.
        let open = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.0);
        let _ = std::fs::remove_file(&self.0);
        drop(open);
    }
}
fn post(path: &str, body: Value, confirmed: bool) -> Request<Body> {
    let mut request = Request::post(path).header("content-type", "application/json");
    if confirmed {
        request = request.header(
            "Plugin-Confirmation",
            dutchman_print::new_job_id().unwrap().repeat(2),
        );
    }
    request.body(Body::from(body.to_string())).unwrap()
}
async fn send(app: &Router, request: Request<Body>) -> (u16, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let code = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        code,
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        },
    )
}
async fn ok(app: &Router, request: Request<Body>, expected: u16) -> Value {
    let (code, body) = send(app, request).await;
    assert_eq!(code, expected, "{body}");
    body
}
async fn confirmation(app: &Router, action: &str, job: Option<&str>) -> Value {
    ok(
        app,
        post(
            "/api/v1/confirmations",
            json!({"action":action,"printer":"test","job":job}),
            false,
        ),
        201,
    )
    .await
}

/// Run one isolated fault. Callers assert the real protocol command counts.
pub async fn exercise(
    backend: Arc<dyn Backend>,
    root: &std::path::Path,
    model: &[u8],
    file: &str,
    action: &str,
) {
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = root.into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(backend, settings);
    let mut bytes = b"--disk\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ntest\r\n--disk\r\nContent-Disposition: form-data; name=\"file\"; filename=\"part.3mf\"\r\n\r\n".to_vec();
    bytes.extend_from_slice(model);
    bytes.extend_from_slice(b"\r\n--disk--\r\n");
    let job = ok(
        &app,
        Request::post("/api/v1/jobs")
            .header("content-type", "multipart/form-data; boundary=disk")
            .body(Body::from(bytes.clone()))
            .unwrap(),
        201,
    )
    .await;
    let id = job["id"].as_str().unwrap();
    let clear = confirmation(&app, "clear", None).await;
    ok(
        &app,
        post(
            "/api/v1/printers/test/clear",
            json!({"confirmation":clear["id"]}),
            true,
        ),
        204,
    )
    .await;
    let entry = if file == "queue.new" {
        Some(
            ok(
                &app,
                post("/api/v1/queue", json!({"job":id,"target":"test"}), false),
                201,
            )
            .await,
        )
    } else {
        None
    };
    let start = if let Some(entry) = &entry {
        let eid = entry["id"].as_str().unwrap();
        let c = ok(
            &app,
            post(
                &format!("/api/v1/queue/{eid}/confirmations"),
                json!({"printer":"test"}),
                false,
            ),
            201,
        )
        .await;
        post(
            &format!("/api/v1/queue/{eid}/dispatch"),
            json!({"confirmation":c["id"]}),
            true,
        )
    } else {
        let c = confirmation(&app, "start", Some(id)).await;
        post(
            &format!("/api/v1/jobs/{id}/start"),
            json!({"confirmation":c["id"]}),
            true,
        )
    };
    if action == "start" {
        let _stuck = StalledSave::new(root.join(file));
        let (code, body) = tokio::time::timeout(Duration::from_secs(15), send(&app, start))
            .await
            .unwrap();
        assert!(code >= 400, "{file}: {body}");
        return;
    }
    let spare = if file == "queue.new" {
        let job = ok(
            &app,
            Request::post("/api/v1/jobs")
                .header("content-type", "multipart/form-data; boundary=disk")
                .body(Body::from(bytes))
                .unwrap(),
            201,
        )
        .await;
        Some(
            ok(
                &app,
                post(
                    "/api/v1/queue",
                    json!({"job":job["id"],"target":"test"}),
                    false,
                ),
                201,
            )
            .await,
        )
    } else {
        None
    };
    let started = ok(&app, start, 200).await;
    let active = started["id"].as_str().unwrap();
    let c = confirmation(&app, action, (action == "cancel").then_some(active)).await;
    let _stuck = StalledSave::new(root.join(file));
    // Queue persistence is independent of stopping: actively stall a queue removal
    // rather than merely leave an unused FIFO in the data directory.
    let pending = if file == "queue.new" {
        let app = app.clone();
        let eid = spare.as_ref().unwrap()["id"].as_str().unwrap().to_owned();
        Some(tokio::spawn(async move {
            send(
                &app,
                Request::delete(format!("/api/v1/queue/{eid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }))
    } else {
        None
    };
    if let Some(pending) = &pending {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!pending.is_finished());
    }
    let route = if action == "stop" {
        "/api/v1/printers/test/stop".into()
    } else {
        format!("/api/v1/jobs/{active}/cancel")
    };
    let (code, body) = tokio::time::timeout(
        Duration::from_secs(15),
        send(&app, post(&route, json!({"confirmation":c["id"]}), true)),
    )
    .await
    .unwrap();
    assert!(code == 200 || code == 500 || code == 503, "{file}: {body}");
    if let Some(pending) = pending {
        assert!(pending.await.unwrap().0 >= 400);
    }
}
