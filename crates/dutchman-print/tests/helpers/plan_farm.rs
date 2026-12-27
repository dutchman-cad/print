//! Read-only fault injection around our simulated backend; no sockets or external programs.
use axum::{body::Body, http::Request, Router};
use dutchman_print::backend::{Backend, Estimate, Job, Options, Printer, PrinterState, Reply};
use dutchman_print::simulated::{Clock, Simulated};
use serde_json::{json, Value};
use std::io::{Cursor, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use tower::ServiceExt as _;

pub const EPOCH: u64 = 1_800_000_000;
#[derive(Default)]
pub struct TestClock(pub AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
pub struct Probe {
    inner: Simulated,
    pub offline: AtomicBool,
    pub slow_status: AtomicBool,
    pub held_job: std::sync::Mutex<Option<String>>,
    pub entered: Notify,
    pub release: Semaphore,
    pub job_reads: AtomicUsize,
    pub starts: AtomicUsize,
    pub stops: AtomicUsize,
    pub cancels: AtomicUsize,
}
impl Backend for Probe {
    fn queue_profile(&self, id: &str) -> Option<(String, Options)> {
        self.inner.queue_profile(id)
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async {
            if self.slow_status.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            let mut printers = self.inner.printers().await?;
            if self.offline.load(Ordering::SeqCst) {
                for p in &mut printers {
                    if p.id == "beta" {
                        p.state = PrinterState::Offline;
                        p.seconds_left = None;
                    }
                }
            }
            Ok(printers)
        })
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async move {
            let unknown = options
                .name
                .as_deref()
                .is_some_and(|s| s.starts_with("unknown"));
            let mut estimate = self.inner.prepare(id, path, printer, options).await?;
            if unknown {
                estimate.seconds = None;
            }
            Ok(estimate)
        })
    }
    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            self.job_reads.fetch_add(1, Ordering::SeqCst);
            let held = self.held_job.lock().unwrap().as_deref() == Some(id);
            if held {
                self.entered.notify_one();
                self.release.acquire().await.unwrap().forget();
            }
            let mut job = self.inner.job(id).await?;
            if job.name.starts_with("unknown") {
                job.estimate.seconds = None;
            }
            Ok(job)
        })
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> Reply<'a, String> {
        self.inner.job_printer(id)
    }
    fn tracked_job(&self, printer: &Printer) -> Option<String> {
        self.inner.tracked_job(printer)
    }
    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.inner.start(id)
    }
    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        self.inner.cancel(id)
    }
    fn pause<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.inner.pause(id)
    }
    fn resume<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.inner.resume(id)
    }
    fn clear<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        self.inner.clear(id)
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        id: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.inner.stop(printer, id, name, path)
    }
    fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        self.inner.forget(id)
    }
    fn copy_job<'a>(&'a self, source: &'a str, ids: &'a [String]) -> Reply<'a, ()> {
        self.inner.copy_job(source, ids)
    }
}

pub struct Farm {
    pub app: Router,
    pub clock: Arc<TestClock>,
    pub probe: Arc<Probe>,
}
impl Farm {
    pub fn new(dir: &Path, printers: usize) -> Self {
        let clock = Arc::new(TestClock(AtomicU64::new(EPOCH)));
        let mut config = String::from("[backend]\nkind='simulated'\n");
        for n in 0..printers {
            let id = match n {
                0 => "alpha".into(),
                1 => "beta".into(),
                2 => "workbench".into(),
                _ => format!("p{n}"),
            };
            let material = if n == 2 { "PETG" } else { "PLA" };
            config.push_str(&format!("[[printers]]\nid='{id}'\nname='{id}'\nmodel='Example'\nfilament_profile='{material}'\n"));
        }
        let probe = Arc::new(Probe {
            inner: Simulated::new(toml::from_str(&config).unwrap(), clock.clone()).unwrap(),
            offline: AtomicBool::new(false),
            slow_status: AtomicBool::new(false),
            held_job: Default::default(),
            entered: Notify::new(),
            release: Semaphore::new(0),
            job_reads: AtomicUsize::new(0),
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
        });
        let mut settings = dutchman_print::ServerConfig {
            clock: clock.clone(),
            ..Default::default()
        };
        settings.storage.data_dir = dir.to_path_buf();
        settings.storage.min_free = 0;
        Self {
            app: dutchman_print::router(probe.clone(), settings),
            clock,
            probe,
        }
    }
    pub fn set_time(&self, timestamp: i64) {
        self.clock
            .0
            .store(u64::try_from(timestamp).unwrap(), Ordering::SeqCst);
    }
    pub async fn send(&self, request: Request<Body>, expected: u16) -> Value {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4 << 20)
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
    pub async fn get(&self, path: &str) -> Value {
        self.send(Request::get(path).body(Body::empty()).unwrap(), 200)
            .await
    }
    pub async fn post(&self, path: &str, body: Value, expected: u16) -> Value {
        self.send(
            Request::post(path)
                .header("content-type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    dutchman_print::new_job_id().unwrap().repeat(2),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
            expected,
        )
        .await
    }
    pub async fn upload(&self, printer: &str, name: &str, material: &str) -> String {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in [
            ("3D/demo.model", "<model/>"),
            ("[Content_Types].xml", "<Types/>"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        let job = self
            .send(
                Request::post(format!(
                    "/api/v1/jobs?printer={printer}&name={name}&filament_profile={material}"
                ))
                .header("content-type", "model/3mf")
                .body(Body::from(zip.finish().unwrap().into_inner()))
                .unwrap(),
                201,
            )
            .await;
        job["id"].as_str().unwrap().to_owned()
    }
    pub async fn add(&self, job: &str, target: &str, copies: usize) -> Vec<Value> {
        let added = self
            .post(
                "/api/v1/queue",
                json!({"job":job,"target":target,"copies":copies}),
                201,
            )
            .await;
        added.as_array().unwrap().clone()
    }
    pub async fn clear(&self, printer: &str) {
        let c = self
            .post(
                "/api/v1/confirmations",
                json!({"action":"clear","printer":printer}),
                201,
            )
            .await;
        self.post(
            &format!("/api/v1/printers/{printer}/clear"),
            json!({"confirmation":c["id"]}),
            204,
        )
        .await;
    }
    pub async fn job_action(&self, job: &str, printer: &str, action: &str) -> Value {
        let c = self
            .post(
                "/api/v1/confirmations",
                json!({"action":action,"printer":printer,"job":job}),
                201,
            )
            .await;
        self.post(
            &format!("/api/v1/jobs/{job}/{action}"),
            json!({"confirmation":c["id"]}),
            200,
        )
        .await
    }
    pub async fn printer_action(&self, printer: &str, action: &str) -> Value {
        let c = self
            .post(
                "/api/v1/confirmations",
                json!({"action":action,"printer":printer}),
                201,
            )
            .await;
        self.post(
            &format!("/api/v1/printers/{printer}/{action}"),
            json!({"confirmation":c["id"]}),
            200,
        )
        .await
    }
    pub async fn dispatch(&self, entry: &Value, printer: &str) -> Value {
        let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
        let c = self
            .post(
                &format!("{path}/confirmations"),
                json!({"printer":printer}),
                201,
            )
            .await;
        self.post(
            &format!("{path}/dispatch"),
            json!({"confirmation":c["id"]}),
            200,
        )
        .await
    }
}
