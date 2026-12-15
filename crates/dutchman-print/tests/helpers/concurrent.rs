//! Concurrent controls use fresh fixtures for every pair.
#![allow(dead_code)]
use dutchman_print::backend::{Backend, Error};

pub const PAIRS: &[(&str, &str)] = &[
    ("pause", "pause"),
    ("resume", "resume"),
    ("cancel", "cancel"),
    ("stop", "stop"),
    ("pause", "cancel"),
    ("cancel", "pause"),
    ("start", "stop"),
    ("stop", "start"),
    ("start", "start"),
];

pub async fn command(
    b: &dyn Backend,
    action: &str,
    p: &dutchman_print::backend::Printer,
) -> Result<(), Error> {
    match action {
        "start" => b.start("one").await.map(|_| ()),
        "pause" => b.pause("test").await.map(|_| ()),
        "resume" => b.resume("test").await.map(|_| ()),
        "cancel" => b.cancel("one").await.map(|_| ()),
        "stop" => b
            .stop(
                "test",
                p.job_id.as_deref().unwrap_or_default(),
                p.job_name.as_deref().unwrap_or_default(),
                p.job_path.as_deref(),
            )
            .await
            .map(|_| ()),
        _ => Err(Error::Unavailable),
    }
}

pub async fn pair(b: &dyn Backend, first: &str, second: &str) {
    let p = b.printer("test").await.unwrap();
    let (a, c) = tokio::join!(command(b, first, &p), command(b, second, &p));
    assert!(a.is_ok() ^ c.is_ok(), "{first}/{second}: {a:?}, {c:?}");
    let error = if a.is_err() {
        a.unwrap_err()
    } else {
        c.unwrap_err()
    };
    assert!(
        matches!(error, Error::Refused(ref message) if message ==
        "Another control is in progress for this printer. Read fresh status before trying again."),
        "{first}/{second}: {error:?}"
    );
}

/// A simulated command transport whose reply stays pending for a bounded interval.
pub struct HeldSimulation {
    pub inner: dutchman_print::simulated::Simulated,
    pub hold: std::sync::atomic::AtomicBool,
    pub commands: std::sync::atomic::AtomicUsize,
}
impl HeldSimulation {
    async fn sent(&self) {
        use std::sync::atomic::Ordering;
        self.commands.fetch_add(1, Ordering::SeqCst);
        if self.hold.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    }
}
macro_rules! held {
    ($name:ident) => {
        fn $name<'a>(
            &'a self,
            id: &'a str,
        ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
            Box::pin(async move {
                self.sent().await;
                self.inner.$name(id).await
            })
        }
    };
}
impl Backend for HeldSimulation {
    fn queue_profile(&self, printer: &str) -> Option<(String, dutchman_print::backend::Options)> {
        self.inner.queue_profile(printer)
    }

    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.inner.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a std::path::Path,
        printer: &'a str,
        options: dutchman_print::backend::Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        self.inner.prepare(id, path, printer, options)
    }
    held!(start);
    held!(pause);
    held!(resume);
    held!(cancel);
    fn clear<'a>(&'a self, printer: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.clear(printer)
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        Box::pin(async move {
            self.sent().await;
            self.inner.stop(printer, identity, name, path).await
        })
    }
    fn job<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.inner.job(id)
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.inner.forget(id)
    }
}

pub async fn queue_pair(backend: std::sync::Arc<dyn Backend>, model: &[u8]) {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt as _;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(backend, settings);
    async fn send(app: &axum::Router, request: Request<Body>, expected: u16) -> Value {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(
            status.as_u16(),
            expected,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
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
    let mut body = b"--pair\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ntest\r\n--pair\r\nContent-Disposition: form-data; name=\"file\"; filename=\"part.3mf\"\r\nContent-Type: application/octet-stream\r\n\r\n".to_vec();
    body.extend_from_slice(model);
    body.extend_from_slice(b"\r\n--pair--\r\n");
    let job = send(
        &app,
        Request::post("/api/v1/jobs")
            .header("content-type", "multipart/form-data; boundary=pair")
            .body(Body::from(body))
            .unwrap(),
        201,
    )
    .await;
    let entry = send(
        &app,
        post(
            "/api/v1/queue",
            json!({"job":job["id"],"target":"test"}),
            false,
        ),
        201,
    )
    .await;
    let clear = send(
        &app,
        post(
            "/api/v1/confirmations",
            json!({"action":"clear","printer":"test"}),
            false,
        ),
        201,
    )
    .await;
    send(
        &app,
        post(
            "/api/v1/printers/test/clear",
            json!({"confirmation":clear["id"]}),
            true,
        ),
        204,
    )
    .await;
    let id = entry["id"].as_str().unwrap();
    let challenge = send(
        &app,
        post(
            &format!("/api/v1/queue/{id}/confirmations"),
            json!({"printer":"test"}),
            false,
        ),
        201,
    )
    .await;
    let path = format!("/api/v1/queue/{id}/dispatch");
    let body = json!({"confirmation":challenge["id"]});
    let (a, b) = tokio::join!(
        app.clone().oneshot(post(&path, body.clone(), true)),
        app.clone().oneshot(post(&path, body, true))
    );
    let a = a.unwrap();
    let b = b.unwrap();
    let (ok, refused) = if a.status() == 200 { (a, b) } else { (b, a) };
    assert_eq!(ok.status(), 200);
    assert_eq!(refused.status(), 409);
    let ok = axum::body::to_bytes(ok.into_body(), 1 << 20).await.unwrap();
    let refused = axum::body::to_bytes(refused.into_body(), 1 << 20)
        .await
        .unwrap();
    let a: Value = serde_json::from_slice(&ok).unwrap();
    let b: Value = serde_json::from_slice(&refused).unwrap();
    assert_eq!(a["state"], "printing");
    assert_eq!(b["error"], "Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically.");
}

/// Install the fake slicer's exact argv fixture in API-created job folders.
pub struct QueuePreparation(pub std::sync::Arc<dyn Backend>);
impl Backend for QueuePreparation {
    fn queue_profile(&self, printer: &str) -> Option<(String, dutchman_print::backend::Options)> {
        self.0.queue_profile(printer)
    }
    fn printer_kind(&self, printer: &str) -> &str {
        self.0.printer_kind(printer)
    }
    fn controls(&self, printer: &str) -> Vec<&'static str> {
        self.0.controls(printer)
    }
    fn bed_ready(&self, printer: &str, detail: Option<&str>) -> bool {
        self.0.bed_ready(printer, detail)
    }
    fn check_control(&self, printer: &str) -> Result<(), Error> {
        self.0.check_control(printer)
    }
    fn review_action<'a>(
        &'a self,
        action: &'a str,
        printer: &'a str,
        job: Option<&'a str>,
    ) -> dutchman_print::backend::Reply<'a, ()> {
        self.0.review_action(action, printer, job)
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, String> {
        self.0.job_printer(id)
    }
    fn printer<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Printer> {
        self.0.printer(id)
    }

    fn printers(
        &self,
    ) -> dutchman_print::backend::Reply<'_, Vec<dutchman_print::backend::Printer>> {
        self.0.printers()
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a std::path::Path,
        printer: &'a str,
        options: dutchman_print::backend::Options,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Estimate> {
        Box::pin(async move {
            let path = path.canonicalize().unwrap();
            let folder = path.parent().unwrap();
            let args = vec![
                "--export-gcode".to_string(),
                "--no-binary-gcode".into(),
                format!("--output={}", folder.join("sliced.gcode").display()),
                "--printer-profile=Machine".into(),
                "--print-profile=Draft".into(),
                "--material-profile=PLA".into(),
                path.display().to_string(),
            ];
            std::fs::write(
                folder.join("expected.json"),
                serde_json::to_vec(&args).unwrap(),
            )
            .unwrap();
            self.0.prepare(id, &path, printer, options).await
        })
    }
    fn start<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.0.start(id)
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.0.cancel(id)
    }
    fn pause<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.0.pause(id)
    }
    fn resume<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.0.resume(id)
    }
    fn job<'a>(
        &'a self,
        id: &'a str,
    ) -> dutchman_print::backend::Reply<'a, dutchman_print::backend::Job> {
        self.0.job(id)
    }
    fn forget<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.0.forget(id)
    }
    fn clear<'a>(&'a self, id: &'a str) -> dutchman_print::backend::Reply<'a, ()> {
        self.0.clear(id)
    }
}
