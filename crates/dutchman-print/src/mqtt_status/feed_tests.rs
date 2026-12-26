use super::*;
use crate::backend::{Backend, Error, Estimate, Job, Options, Printer, Reply};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Counting(AtomicUsize);
impl Backend for Counting {
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(vec![serde_json::from_value(serde_json::json!({"id":"one", "name":"Test", "model":"Test", "state":"idle", "controls":[]})).unwrap()])
        })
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
        panic!("MQTT must never start a job")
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
}
fn config(port: u16) -> Config {
    toml::from_str(&format!("host = '127.0.0.1'\nport = {port}")).unwrap()
}

#[tokio::test]
async fn mqtt_adds_no_reads_when_existing_service_readers_keep_status_current() {
    let directory = tempfile::tempdir().unwrap();
    let backend = Arc::new(Counting::default());
    let app = crate::server::coverage_tests::app_with(directory.path(), backend.clone());
    // Identical readers before and after enabling MQTT.
    for _ in 0..10 {
        app.backend.printers().await.unwrap();
    }
    assert_eq!(backend.0.load(Ordering::SeqCst), 10);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    start(config(listener.local_addr().unwrap().port()), &app);
    let (_socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    for _ in 0..10 {
        app.backend.printers().await.unwrap();
    }
    // Cover a publication timer tick while the broker is silent.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(backend.0.load(Ordering::SeqCst), 20);
    assert_eq!(app.backend.telemetry.snapshot().len(), 1);
    assert_eq!(crate::mqtt_status::history_read_count(directory.path()), 1);
    drop(app);
}

#[tokio::test]
async fn history_contents_are_read_only_at_startup_or_after_a_file_change() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let path = root.join("history.jsonl");
    let mut latest = Latest::default();
    for _ in 0..30 {
        assert!(latest.get(root).await.is_null());
    }
    assert_eq!(crate::mqtt_status::history_read_count(root), 1);
    let line = b"{\"printer\":\"one\",\"printer_kind\":\"simulated\",\"outcome\":\"done\",\"ended_at\":\"2026-12-25T00:00:00Z\"}\n";
    tokio::fs::write(&path, line).await.unwrap();
    for _ in 0..30 {
        assert_eq!(latest.get(root).await["outcome"], "done");
    }
    assert_eq!(crate::mqtt_status::history_read_count(root), 2);
    // A changed, damaged journal is attempted once, without a periodic retry storm.
    tokio::fs::write(&path, b"broken\n").await.unwrap();
    for _ in 0..30 {
        assert!(latest.get(root).await.is_null());
    }
    assert_eq!(crate::mqtt_status::history_read_count(root), 3);
    tokio::fs::write(&path, line).await.unwrap();
    assert_eq!(latest.get(root).await["outcome"], "done");
    assert_eq!(crate::mqtt_status::history_read_count(root), 4);
}

#[tokio::test(start_paused = true)]
async fn mqtt_shares_active_reads_and_keeps_a_quiet_printer_available() {
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    let backend = Arc::new(Counting::default());
    let safety = Arc::new(crate::safety::Safety::new(backend.clone()));
    let worker = tokio::spawn(refresh(Arc::downgrade(&safety)));
    settle().await;
    let mut expected = 1;
    assert_eq!(backend.0.load(Ordering::SeqCst), expected);
    // While the service reads anyway, MQTT adds nothing.
    for round in 0..8 {
        tokio::time::advance(Duration::from_secs(14)).await;
        if round % 2 == 0 {
            // Notification polling uses the raw backend and only shares measurements.
            for printer in backend.printers().await.unwrap() {
                safety.telemetry.observe_raw(&printer);
            }
        } else {
            safety.printers().await.unwrap();
        }
        expected += 1;
        tokio::time::advance(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(backend.0.load(Ordering::SeqCst), expected);
    }
    // With nobody else reading, it reads at most four times a minute, and that is enough for
    // a printer that answers to stay available the whole time.
    for _ in 0..300 {
        tokio::time::advance(Duration::from_secs(1)).await;
        settle().await;
        assert!(safety.telemetry.snapshot().iter().all(|r| r.available()));
    }
    let added = backend.0.load(Ordering::SeqCst) - expected;
    assert!((10..=20).contains(&added), "{added}");
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
}
