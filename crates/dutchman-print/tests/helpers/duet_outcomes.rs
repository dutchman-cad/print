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
    needs_clearing: Option<bool>,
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
    pub async fn new(raw: Arc<Printers>, root: &Path, input: &Path, action: &str) -> Self {
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = root.join("outcome-api");
        settings.storage.min_free = 0;
        std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
        let (app, safety) = dutchman_print::router_with_shutdown(raw.clone(), settings);
        // The service loads its saved files on its first request; make that request
        // before the print starts so it cannot replace live state.
        let (status, _) = send(
            &app,
            Request::get("/api/v1/printers")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, 200);
        safety.clear("test").await.unwrap();
        // Prepare and start the job through this service, so it saved a review and
        // records the print in its history.
        safety
            .prepare(
                "one",
                input,
                "test",
                dutchman_print::backend::Options::default(),
            )
            .await
            .unwrap();
        safety.start("one").await.unwrap();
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
        let needs_clearing = safety.printer("test").await.unwrap().needs_clearing;
        Self {
            app,
            needs_clearing,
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
            assert_eq!(body["sent"], false, "{} {status}: {body}", self.route);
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
            self.needs_clearing
        );
    }
}
