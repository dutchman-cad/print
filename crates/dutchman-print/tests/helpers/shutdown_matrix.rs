//! A real HTTP service draining a confirmed command against a protocol fixture.
use dutchman_print::{
    backend::{Backend, Error, Estimate, Job, Options, Printer, Reply},
    printers::Printers,
};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;

pub struct Case {
    app: axum::Router,
    safety: Arc<dutchman_print::safety::Safety>,
    raw: Arc<dyn Backend>,
    root: std::path::PathBuf,
    path: String,
    job: String,
    body: String,
    before_send: bool,
    job: String,
}
impl Case {
    pub async fn new(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        action: &str,
    ) -> Self {
        Self::with_backend(raw, root, printer, job, None, action, false).await
    }
    /// Like `new`, but the job is not prepared yet: this service prepares and starts it
    /// itself, so it saved a review and records the print in its history.
    #[allow(dead_code)] // Used by the Bambu, Duet, Moonraker, PrusaLink, OctoPrint and Repetier cases.
    pub async fn prepared(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        input: &std::path::Path,
        action: &str,
    ) -> Self {
        Self::with_backend(raw, root, printer, job, Some(input), action, false).await
    }
    async fn with_backend(
        raw: Arc<dyn Backend>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        input: Option<&std::path::Path>,
        action: &str,
        before_send: bool,
    ) -> Self {
        let root = root.join("shutdown-api");
        std::fs::create_dir_all(&root).unwrap();
        let mut settings = dutchman_print::ServerConfig::default();
        settings.storage.data_dir = root.clone();
        settings.storage.min_free = 0;
        let (app, safety) = dutchman_print::router_with_shutdown(raw.clone(), settings);
        match input {
            Some(input) => {
                // The service loads its saved files on its first request; make that
                // request before the print starts so it cannot replace live state.
                let response = app
                    .clone()
                    .oneshot(
                        axum::http::Request::get("/api/v1/printers")
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert!(response.status().is_success());
                safety.clear(printer).await.unwrap();
                safety
                    .prepare(job, input, printer, Options::default())
                    .await
                    .unwrap();
                safety.start(job).await.unwrap();
            }
            // The caller prepared the job on the raw backend, so this service never saved a
            // review for it; start it there to get a live print to stop.
            None => {
                safety.clear(printer).await.unwrap();
                raw.start(job).await.unwrap();
            }
        }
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
            before_send,
            job: job.into(),
            safety,
            raw,
            root,
            job: job.into(),
            path: if action == "stop" {
                format!("/api/v1/printers/{printer}/stop")
            } else {
                format!("/api/v1/jobs/{job}/cancel")
            },
            body: serde_json::json!({"confirmation":value["id"]}).to_string(),
        }
    }
    /// Confirm again after Pause has reached the real server and holds the command lock.
    #[allow(dead_code)] // Used by the PrusaLink and Moonraker real-boundary cases.
    pub async fn confirm_stop(&mut self, printer: &str) {
        let response = self
            .app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/v1/confirmations")
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({"action":"stop","printer":printer}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::CREATED);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        self.body = serde_json::json!({"confirmation":value["id"]}).to_string();
    }

    #[allow(dead_code)] // Other protocols retain their existing boundary matrix.
    pub async fn drain_live_status(
        mut self,
        entered: &tokio::sync::Notify,
        release: &tokio::sync::Notify,
    ) {
        self.before_send = true;
        self.drain(entered, release, "test", "stop").await;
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
        let requested = tokio::time::Instant::now();
        socket.write_all(format!("POST {} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nPlugin-Confirmation: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", self.path, "a".repeat(64), self.body.len(), self.body).as_bytes()).await.unwrap();
        tokio::time::timeout_at(requested + Duration::from_secs(4), entered.notified())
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
        tokio::time::timeout_at(
            if self.before_send {
                requested + Duration::from_secs(4)
            } else {
                tokio::time::Instant::now() + Duration::from_secs(30)
            },
            socket.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(began) + Duration::from_secs(6),
            server,
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert!(began.elapsed() < Duration::from_secs(6));
        self.safety.flush_history().await;
        let rows = dutchman_print::history::query(&self.root, &Default::default())
            .await
            .unwrap();
        // Clearing the bed before the print adds its own entry; the job adds one more.
        let jobs: Vec<_> = rows
            .iter()
            .filter(|row| row.outcome != "bed_clear")
            .collect();
        assert_eq!(
            jobs.len(),
            1,
            "{action}: one job history entry: {rows:?}; job: {:?}; pending: {:?}",
            self.safety.job(&self.job).await,
            std::fs::read_to_string(self.root.join("history-pending.json"))
        );
        let terminal: Vec<_> = rows
            .iter()
            .filter(|row| matches!(row.outcome.as_str(), "stopped" | "cancelled"))
            .collect();
        assert_eq!(
            terminal.len(),
            1,
            "{action}: one terminal history entry: {rows:?}; job: {:?}",
            self.safety.job(&self.job).await
        );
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

/// Test-owned boundaries at the Backend seam. Protocol dispatch still uses Printers.
/// These deliberately do not claim to instrument Printers' private command mutex.
#[derive(Clone, Copy)]
pub enum Boundary {
    CommandLock,
    LiveStatus,
}

pub struct Pending {
    pub entered: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
    boundary: Boundary,
    command: Arc<tokio::sync::Mutex<()>>,
    held: tokio::sync::Mutex<Option<tokio::sync::OwnedMutexGuard<()>>>,
}
impl Pending {
    async fn wait(&self, raw: &Printers, printer: &str) -> Result<(), Error> {
        match self.boundary {
            Boundary::CommandLock => {
                let waiting = self.command.lock();
                tokio::pin!(waiting);
                // Poll the lock to establish that the command actually waits on it.
                std::future::poll_fn(|cx| {
                    assert!(std::future::Future::poll(waiting.as_mut(), cx).is_pending());
                    std::task::Poll::Ready(())
                })
                .await;
                self.entered.notify_one();
                self.release.notified().await;
                self.held.lock().await.take();
                let _guard = waiting.await;
            }
            Boundary::LiveStatus => {
                // Keep the live read pending across shutdown before delivering its result.
                let read = async {
                    let report = raw.printer(printer).await;
                    self.entered.notify_one();
                    self.release.notified().await;
                    report
                };
                read.await?;
            }
        }
        Ok(())
    }
}
struct PendingBackend {
    raw: Arc<Printers>,
    pending: Arc<Pending>,
}
impl Backend for PendingBackend {
    fn printer_kind(&self, p: &str) -> &str {
        self.raw.printer_kind(p)
    }
    fn controls(&self, p: &str) -> Vec<&'static str> {
        self.raw.controls(p)
    }
    fn check_control(&self, p: &str) -> Result<(), Error> {
        self.raw.check_control(p)
    }
    fn bed_ready(&self, p: &str, d: Option<&str>) -> bool {
        self.raw.bed_ready(p, d)
    }
    fn latches_terminal_reports(&self, p: &str) -> bool {
        self.raw.latches_terminal_reports(p)
    }
    fn shutdown(&self) -> Reply<'_, ()> {
        self.raw.shutdown()
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        self.raw.printers()
    }
    fn printer<'a>(&'a self, p: &'a str) -> Reply<'a, Printer> {
        self.raw.printer(p)
    }
    fn clear<'a>(&'a self, p: &'a str) -> Reply<'a, ()> {
        self.raw.clear(p)
    }
    fn review_action<'a>(&'a self, a: &'a str, p: &'a str, j: Option<&'a str>) -> Reply<'a, ()> {
        self.raw.review_action(a, p, j)
    }
    fn prepare<'a>(
        &'a self,
        j: &'a str,
        i: &'a std::path::Path,
        p: &'a str,
        o: Options,
    ) -> Reply<'a, Estimate> {
        self.raw.prepare(j, i, p, o)
    }
    fn start<'a>(&'a self, j: &'a str) -> Reply<'a, Job> {
        self.raw.start(j)
    }
    fn pause<'a>(&'a self, p: &'a str) -> Reply<'a, Job> {
        self.raw.pause(p)
    }
    fn resume<'a>(&'a self, p: &'a str) -> Reply<'a, Job> {
        self.raw.resume(p)
    }
    fn job<'a>(&'a self, j: &'a str) -> Reply<'a, Job> {
        self.raw.job(j)
    }
    fn forget<'a>(&'a self, j: &'a str) -> Reply<'a, ()> {
        self.raw.forget(j)
    }
    fn history_file<'a>(&'a self, j: &'a str) -> Reply<'a, Option<(String, u64)>> {
        self.raw.history_file(j)
    }
    fn job_printer<'a>(&'a self, j: &'a str) -> Reply<'a, String> {
        self.raw.job_printer(j)
    }
    fn cancel<'a>(&'a self, j: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let printer = self.raw.job_printer(j).await?;
            self.pending.wait(&self.raw, &printer).await?;
            self.raw.cancel(j).await
        })
    }
    fn stop<'a>(
        &'a self,
        p: &'a str,
        id: &'a str,
        n: &'a str,
        path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            self.pending.wait(&self.raw, p).await?;
            self.raw.stop(p, id, n, path).await
        })
    }
}
impl Case {
    pub async fn pending(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        action: &str,
        boundary: Boundary,
    ) -> (Self, Arc<Pending>) {
        Self::pending_with(raw, root, printer, job, None, action, boundary).await
    }
    /// Like `pending`, but this service prepares and starts the job itself (see `prepared`).
    #[allow(dead_code)] // Used by the Bambu, Duet, Moonraker, PrusaLink, OctoPrint and Repetier cases.
    pub async fn pending_prepared(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        input: &std::path::Path,
        action: &str,
        boundary: Boundary,
    ) -> (Self, Arc<Pending>) {
        Self::pending_with(raw, root, printer, job, Some(input), action, boundary).await
    }
    async fn pending_with(
        raw: Arc<Printers>,
        root: &std::path::Path,
        printer: &str,
        job: &str,
        input: Option<&std::path::Path>,
        action: &str,
        boundary: Boundary,
    ) -> (Self, Arc<Pending>) {
        let command = Arc::new(tokio::sync::Mutex::new(()));
        let held = command.clone().lock_owned().await;
        let pending = Arc::new(Pending {
            entered: Default::default(),
            release: Default::default(),
            boundary,
            command,
            held: tokio::sync::Mutex::new(Some(held)),
        });
        let backend = Arc::new(PendingBackend {
            raw,
            pending: pending.clone(),
        });
        (
            Self::with_backend(backend, root, printer, job, input, action, true).await,
            pending,
        )
    }
}
