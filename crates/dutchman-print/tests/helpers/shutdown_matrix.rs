//! A real HTTP service draining a confirmed command against a protocol fixture.
use dutchman_print::{backend::Backend, printers::Printers};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;

pub struct Case {
    app: axum::Router,
    safety: Arc<dutchman_print::safety::Safety>,
    root: std::path::PathBuf,
    path: String,
    body: String,
}
impl Case {
    pub async fn new(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        action: &str,
    ) -> Self {
        let root = root.join("shutdown-api");
        std::fs::create_dir_all(&root).unwrap();
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = root.clone();
        settings.storage.min_free = 0;
        let (app, safety) = dutchman_print::router_with_shutdown(raw, settings);
        safety.clear(printer).await.unwrap();
        safety.start(job).await.unwrap();
        let response = app.clone().oneshot(axum::http::Request::post("/api/v1/confirmations")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(serde_json::json!({"action":action,"printer":printer,"job":(action == "cancel").then_some(job)}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::CREATED);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        Self {
            app,
            safety,
            root,
            path: if action == "stop" {
                format!("/api/v1/printers/{printer}/stop")
            } else {
                format!("/api/v1/jobs/{job}/cancel")
            },
            body: serde_json::json!({"confirmation":value["id"]}).to_string(),
        }
    }
    pub async fn drain(
        self,
        entered: &tokio::sync::Notify,
        release: &tokio::sync::Notify,
        printer: &str,
        action: &str,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (signal, stopped) = tokio::sync::oneshot::channel();
        let (seen, received) = tokio::sync::oneshot::channel();
        let safety = self.safety.clone();
        let server = tokio::spawn(async move {
            dutchman_print::service::serve_until(listener, self.app, safety.as_ref(), async {
                stopped.await.unwrap();
                seen.send(()).unwrap();
            })
            .await
        });
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        socket.write_all(format!("POST {} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nPlugin-Confirmation: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", self.path, "a".repeat(64), self.body.len(), self.body).as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), entered.notified())
            .await
            .unwrap();
        let began = std::time::Instant::now();
        signal.send(()).unwrap();
        received.await.unwrap();
        // Pass the old two-second drain while retaining time in the send budget.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(
            !server.is_finished(),
            "shutdown abandoned the confirmed {action}"
        );
        release.notify_one();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(30),
            socket.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(began.elapsed() < Duration::from_secs(6));
        self.safety.flush_history().await;
        let rows = dutchman_print::history::query(&self.root, &Default::default())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "one history entry: {rows:?}");
        let terminal: Vec<_> = rows
            .iter()
            .filter(|row| matches!(row.outcome.as_str(), "stopped" | "cancelled"))
            .collect();
        assert_eq!(terminal.len(), 1, "one terminal history entry: {rows:?}");
        assert_eq!(
            terminal[0].outcome,
            if action == "stop" {
                "stopped"
            } else {
                "cancelled"
            }
        );
        let printers = self.safety.printers().await.unwrap();
        assert_eq!(
            printers
                .iter()
                .find(|p| p.id == printer)
                .unwrap()
                .needs_clearing,
            Some(true)
        );
    }
}
