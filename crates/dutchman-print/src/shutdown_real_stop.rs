//! Real-router shutdown regression tests with a held synthetic printer reply.
use dutchman_print::backend::{Backend, Error, Estimate, Job, Options, Printer, Reply};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    sync::{Mutex, Notify},
};
use tower::ServiceExt as _;

struct HeldPrinter {
    entered: Notify,
    before_send: Option<Arc<Notify>>,
    release: Notify,
    events: Mutex<Vec<&'static str>>,
}
impl HeldPrinter {
    fn report() -> Printer {
        serde_json::from_value(serde_json::json!({
            "id":"test", "name":"Synthetic", "model":"Synthetic",
            "state":"printing", "controls":["stop"],
            "job_id":"external-job", "job_name":"Synthetic job"
        }))
        .unwrap()
    }
}
impl Backend for HeldPrinter {
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async { Ok(vec![Self::report()]) })
    }
    fn prepare<'a>(
        &'a self,
        _: &'a str,
        _: &'a Path,
        _: &'a str,
        _: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn start<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn cancel<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn pause<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn resume<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn job<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
        Box::pin(async { Err(Error::NotFound) })
    }
    fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        _: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            assert_eq!(
                (printer, identity, name),
                ("test", "external-job", "Synthetic job")
            );
            if let Some(release) = &self.before_send {
                self.entered.notify_one();
                release.notified().await;
            }
            self.events.lock().await.push("stop");
            self.entered.notify_one();
            self.release.notified().await;
            self.events.lock().await.push("reply");
            Ok(Self::report())
        })
    }
    fn shutdown(&self) -> Reply<'_, ()> {
        Box::pin(async {
            self.events.lock().await.push("disconnect");
            Ok(())
        })
    }
}

async fn check(release_reply: bool) {
    check_at_boundary(release_reply, None).await;
}

async fn check_at_boundary(release_reply: bool, boundary: Option<&str>) {
    let before_send = boundary.map(|_| Arc::new(Notify::new()));
    let printer = Arc::new(HeldPrinter {
        before_send: before_send.clone(),
        entered: Notify::new(),
        release: Notify::new(),
        events: Mutex::new(Vec::new()),
    });
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir(&settings.storage.data_dir).unwrap();
    let (app, safety) = dutchman_print::router_with_shutdown(printer.clone(), settings);
    let challenge = app
        .clone()
        .oneshot(
            axum::http::Request::post("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"action":"stop","printer":"test"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(challenge.status(), axum::http::StatusCode::CREATED);
    let bytes = axum::body::to_bytes(challenge.into_body(), 1 << 20)
        .await
        .unwrap();
    let challenge: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let body = serde_json::json!({"confirmation":challenge["id"]}).to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (signal, stopped) = tokio::sync::oneshot::channel();
    let (seen, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        super::serve_until(listener, app, safety.as_ref(), async {
            stopped.await.unwrap();
            seen.send(()).unwrap();
        })
        .await
    });
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket.write_all(format!("POST /api/v1/printers/test/stop HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nPlugin-Confirmation: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", "a".repeat(64), body.len(), body).as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), printer.entered.notified())
        .await
        .unwrap();
    let began = std::time::Instant::now();
    signal.send(()).unwrap();
    received.await.unwrap();
    if let Some(release) = before_send {
        // Keep the confirmed request before the send boundary beyond the old
        // two-second drain, but comfortably inside its four-second budget.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(
            !printer.events.lock().await.contains(&"disconnect"),
            "{boundary:?}: printer disconnected while confirmed Stop could still be sent"
        );
        release.notify_one();
        printer.entered.notified().await;
    }
    assert_eq!(*printer.events.lock().await, vec!["stop"]);
    if release_reply {
        printer.release.notify_one();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(30),
            socket.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("Synthetic job"), "{response}");
    }
    tokio::time::timeout(Duration::from_secs(30), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // Shutdown drains for at most five seconds and finishes within six.
    assert!(began.elapsed() < Duration::from_secs(6));
    assert_eq!(
        *printer.events.lock().await,
        if release_reply {
            vec!["stop", "reply", "disconnect"]
        } else {
            vec!["stop", "disconnect"]
        }
    );
    // Let the abandoned HTTP task finish and drain its socket before leaving the test.
    if !release_reply {
        printer.release.notify_one();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(30), socket.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn real_stop_reply_drains_before_printer_disconnect() {
    check(true).await;
}

#[tokio::test]
async fn unanswered_real_stop_cannot_extend_shutdown_past_six_seconds() {
    check(false).await;
}

// Protocol fixtures must separately establish where each real backend waits.
#[tokio::test]
async fn confirmed_stop_before_send_retains_transport_for_its_budget() {
    check_at_boundary(true, Some("before send")).await;
}
