//! Real service recovery using only a simulated printer and loopback HTTP.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[cfg(unix)]
#[path = "helpers/controls.rs"]
mod controls;
#[cfg(unix)]
#[path = "helpers/moonraker.rs"]
mod fake;
#[cfg(unix)]
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/recovery_service.rs"]
mod service;
use serde_json::{json, Value};
#[cfg(unix)]
use service::start_config;
use service::{request, start};
#[cfg(unix)]
use std::process::Command;
use std::time::Duration;

async fn recover(fifo: bool) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let jobs = data.join("jobs.json");
    #[cfg(unix)]
    let pipe = if fifo {
        assert!(Command::new("mkfifo")
            .arg(&jobs)
            .status()
            .unwrap()
            .success());
        Some(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&jobs)
                .unwrap(),
        )
    } else {
        None
    };
    if !fifo {
        std::fs::write(&jobs, b"{damaged").unwrap();
    }
    let (_service, address) = start(dir.path()).await;
    // Requests that need the saved files queue up behind a stuck read, as a busy screen would.
    let waiting: Vec<_> = (0..if fifo { 12 } else { 0 })
        .map(|_| {
            let client = address.clone();
            tokio::spawn(async move { request(&client, "GET", "/api/v1/queue", Value::Null).await })
        })
        .collect();
    let began = std::time::Instant::now();
    let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["controls"], json!(["stop"]));
    // Cancel must answer even when the tracked job cannot yet be loaded. It
    // must never turn an unknown job into printer-level Stop.
    let (code, refused) = tokio::time::timeout(
        Duration::from_secs(10),
        request(
            &address,
            "POST",
            "/api/v1/jobs/0123456789abcdef0123456789abcdef/cancel",
            json!({"confirmation":"unknown"}),
        ),
    )
    .await
    .unwrap();
    assert!((400..500).contains(&code), "{code}: {refused}");
    let stop = json!({"action":"stop","printer":"demo"});
    let (code, challenge) = request(&address, "POST", "/api/v1/confirmations", stop).await;
    assert_eq!(code, 201, "{challenge}");
    let used = json!({"confirmation":challenge["id"]});
    let path = "/api/v1/printers/demo/stop";
    let (code, stopped) = request(&address, "POST", path, used.clone()).await;
    assert_eq!(code, 200, "{stopped}");
    assert_eq!(stopped["state"], "idle");
    // Three requests of about a second each; waiting in line would take over half a minute.
    assert!(began.elapsed() < Duration::from_secs(20));
    // Replace the pathname atomically; release an already-open FIFO separately.
    let repaired = data.join("repaired.json");
    std::fs::write(&repaired, b"{}").unwrap();
    std::fs::rename(&repaired, &jobs).unwrap();
    #[cfg(unix)]
    drop(pipe);
    for request in waiting {
        request.await.unwrap();
    }
    // The same service reads the repaired file; no restart is needed.
    let (code, queue) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{queue}");
    let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
    assert_eq!(code, 200, "{printers}");
    assert_eq!(printers[0]["state"], "idle");
    assert_ne!(printers[0]["controls"], json!(["stop"]));
    let (code, clear) = request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"clear","printer":"demo"}),
    )
    .await;
    assert_eq!(code, 201, "{clear}");
    let (code, replay) = request(&address, "POST", "/api/v1/printers/demo/stop", used).await;
    assert!((400..500).contains(&code), "{code}: {replay}");
    assert_eq!(
        request(&address, "GET", "/api/v1/printers", Value::Null)
            .await
            .1[0]["state"],
        "idle"
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_recovers_after_damaged_jobs_are_repaired() {
    recover(false).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_recovers_after_jobs_fifo_is_replaced() {
    recover(true).await;
}

/// Exercise the executable, including authentication, initialization and durable confirmations.
#[cfg(unix)]
async fn moonraker_fifo(file: &str, repaired: Value) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let path = data.join(file);
    assert!(Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    // Keep the read open but never supply bytes. Closing this after replacement also
    // releases any already-open reader, without leaving a writer thread behind.
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let printer = fake::Fake::new().await;
    {
        let mut machine = printer.shared.machine.lock().await;
        machine.state = "printing".into();
        machine.name = "synthetic.gcode".into();
        machine.id = Some("syntheticexecution".into());
    }
    // A second, idle printer takes the competing requests: Print only issues a Pause for a
    // job it tracks, so an untracked running job would be refused before any file is read.
    let idle = fake::Fake::new().await;
    let settings = format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='test'\nname='Synthetic'\nmodel='Synthetic'\napi_key='secret'\nurl={}\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='moonraker'\nid='idle'\nname='Idle'\nmodel='Synthetic'\napi_key='secret'\nurl={}\n",
        serde_json::to_string(&printer.url).unwrap(),
        serde_json::to_string(&idle.url).unwrap()
    );
    let (_service, address) = start_config(dir.path(), Some(settings)).await;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(13));
    let waiting: Vec<_> = (0..12)
        .map(|_| {
            let address = address.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                // Unlike Stop, a bed-clear confirmation must read durable confirmations.
                // For the other files this request first waits for normal service
                // initialization.
                request(
                    &address,
                    "POST",
                    "/api/v1/confirmations",
                    json!({"action":"clear","printer":"idle"}),
                )
                .await
            })
        })
        .collect();
    barrier.wait().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut waiting = waiting;
    let mut early = Vec::new();
    for request in waiting.iter_mut().filter(|request| request.is_finished()) {
        early.push(request.await);
    }
    assert!(
        early.is_empty(),
        "{file}: competing requests must still be waiting: {early:?}"
    );
    let began = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(20), async {
        let (code, printers) = request(&address, "GET", "/api/v1/printers", Value::Null).await;
        assert_eq!(code, 200, "{file}: {printers}");
        assert_eq!(printers[0]["state"], "printing");
        let (code, challenge) = request(
            &address,
            "POST",
            "/api/v1/confirmations",
            json!({"action":"stop","printer":"test"}),
        )
        .await;
        assert_eq!(code, 201, "{file}: {challenge}");
        let (code, stopped) = request(
            &address,
            "POST",
            "/api/v1/printers/test/stop",
            json!({"confirmation":challenge["id"]}),
        )
        .await;
        assert_eq!(code, 200, "{file}: {stopped}");
        assert_eq!(printer.commands().await, vec!["/printer/print/cancel"]);
    })
    .await
    .unwrap();
    assert!(began.elapsed() < Duration::from_secs(20), "{file}");

    let replacement = data.join("replacement.json");
    std::fs::write(&replacement, serde_json::to_vec(&repaired).unwrap()).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    drop(pipe);
    for pending in waiting {
        pending.await.unwrap();
    }
    // A normal route requires successful initialization of all saved files. A
    // non-Stop confirmation additionally requires loading the durable ledger.
    let (code, queue) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
    assert_eq!(code, 200, "{file}: {queue}");
    let (code, clear) = request(
        &address,
        "POST",
        "/api/v1/confirmations",
        json!({"action":"clear","printer":"test"}),
    )
    .await;
    assert_eq!(code, 201, "{file}: {clear}");
    let ledger: Value =
        serde_json::from_slice(&std::fs::read(data.join("confirmations.json")).unwrap()).unwrap();
    assert!(
        ledger["challenges"]
            .get(clear["id"].as_str().unwrap())
            .is_some(),
        "{file}: repaired ledger must save new confirmations"
    );
    assert_eq!(printer.commands().await, vec!["/printer/print/cancel"]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_saved_fifo_is_replaced() {
    moonraker_fifo("saved.json", json!({})).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_queue_fifo_is_replaced() {
    moonraker_fifo("queue.json", json!([])).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_safety_fifo_is_replaced() {
    moonraker_fifo("safety.json", json!({"reviews":{}})).await;
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_stop_stays_quick_and_recovers_after_confirmations_fifo_is_replaced() {
    moonraker_fifo("confirmations.json", json!({"challenges":{},"headers":{}})).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_file_that_is_only_slow_names_the_disk_and_no_backup() {
    for file in ["jobs.json", "safety.json", "saved.json", "queue.json"] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let path = data.join(file);
        assert!(Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        // Held open without bytes, so the read gets no answer until this closes.
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let (_service, address) = start(dir.path()).await;
        let (code, body) = request(&address, "GET", "/api/v1/queue", Value::Null).await;
        assert_eq!(code, 500, "{file}: {body}");
        assert_eq!(
            body["error"],
            "Reading the saved jobs takes too long. Check the disk with the private data folder.",
            "{file}"
        );
        drop(pipe);
    }
}
