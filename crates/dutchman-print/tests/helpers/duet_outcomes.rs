//! Public outcome assertions shared by the two synthetic Duet transports.
use axum::{body::Body, http::Request, Router};
use dutchman_print::{backend::Backend, printers::Printers, safety::Safety};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tower::ServiceExt as _;

pub struct Case {
    pub app: Router,
    pub safety: Arc<Safety>,
    route: String,
    confirmation: Value,
    history: Value,
}
async fn send(app: &Router, request: Request<Body>) -> (u16, Value) {
    let response = tokio::time::timeout(Duration::from_secs(60), app.clone().oneshot(request))
        .await
        .unwrap()
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}
impl Case {
    pub async fn new(raw: Arc<Printers>, root: &Path, action: &str) -> Self {
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = root.join("outcome-api");
        settings.storage.min_free = 0;
        std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
        let (app, safety) = dutchman_print::router_with_shutdown(raw.clone(), settings);
        safety.clear("test").await.unwrap();
        // The job was prepared on the raw backend, so this service has no saved review;
        // start it there to get a live print to control.
        raw.start("one").await.unwrap();
        if action == "resume" {
            safety.pause("test").await.unwrap();
        }
        let (status, confirmation) = send(&app, Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(json!({"action":action,"printer":"test","job":(action == "cancel").then_some("one")}).to_string())).unwrap()).await;
        assert_eq!(status, 201, "{confirmation}");
        let history = send(
            &app,
            Request::get("/api/v1/history").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(history.0, 200);
        Self {
            app,
            safety,
            confirmation,
            history: history.1,
            route: if action == "cancel" {
                "/api/v1/jobs/one/cancel".into()
            } else {
                format!("/api/v1/printers/test/{action}")
            },
        }
    }
    pub async fn dispatch(&self, sent: bool) {
        let (status, body) = send(
            &self.app,
            Request::post(&self.route)
                .header("content-type", "application/json")
                .header("Plugin-Confirmation", "a".repeat(64))
                .body(Body::from(
                    json!({"confirmation":self.confirmation["id"]}).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert!(status >= 400, "{status}: {body}");
        if sent {
            assert!(body.get("sent").is_none(), "{body}");
        } else {
            assert_eq!(body["sent"], false, "{body}");
        }
    }
    pub async fn unchanged(&self) {
        self.safety.flush_history().await;
        let (status, history) = send(
            &self.app,
            Request::get("/api/v1/history").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(history, self.history);
        assert_eq!(
            self.safety.printer("test").await.unwrap().needs_clearing,
            Some(false)
        );
    }
}
