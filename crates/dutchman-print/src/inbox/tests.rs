use super::*;
use crate::backend::{Backend, JobState};
use crate::simulated::{Simulated, WallClock};
use std::io::{Cursor, Write as _};

const FARM: &str =
    "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n";

fn model() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("3D/demo.model", "<model/>"),
        ("[Content_Types].xml", "<Types/>"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
fn app(data: &std::path::Path) -> Shared {
    let config = crate::config::Config::from_text(FARM, None).unwrap();
    let raw = Arc::new(Simulated::new(config, Arc::new(WallClock)).unwrap());
    super::super::coverage_tests::app_with(data, raw)
}
fn folder(path: &std::path::Path, done: &str) -> Folder {
    toml::from_str(&format!(
        "path = '{}'\nprinter = 'demo'\ndone = '{done}'",
        path.display()
    ))
    .unwrap()
}
async fn tick(
    app: &Shared,
    folder: &Folder,
    worker: &io::Worker,
    ledger: &mut Option<Ledger>,
    previous: &mut BTreeMap<String, io::Stamp>,
    report: &mut Report,
) -> Result<(), String> {
    look(
        app,
        folder,
        worker,
        &app.config.storage.data_dir.join("inbox-test.json"),
        ledger,
        previous,
        report,
    )
    .await
}

#[tokio::test]
async fn inbox_slow_exports_restart_and_intentional_repeat_never_start_a_printer() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    let folder = folder(&exports, "move");
    let worker = io::Worker::new().unwrap();
    let mut service = app(&data);
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    let bytes = model();
    // Five arrivals: three distinct good files, one damaged file, and the first part again.
    for name in ["one.3mf", "two.3mf", "three.3mf", "broken.3mf"] {
        std::fs::write(exports.join(name), b"partial").unwrap();
    }
    tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert!(service.queue.lock().await.is_empty());
    for name in ["one.3mf", "two.3mf", "three.3mf"] {
        std::fs::write(exports.join(name), &bytes).unwrap();
    }
    tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert!(service.queue.lock().await.is_empty());
    // Restart while the three valid exports are still settling.
    drop(service);
    service = app(&data);
    *service.initialized.lock().await = false;
    ledger = None;
    previous.clear();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 3);
    assert!(exports.join("broken.3mf").exists());
    assert!(exports.join("broken.3mf.not-queued.txt").exists());
    std::fs::write(exports.join("one.3mf"), &bytes).unwrap();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    let entries = service.queue.lock().await.clone();
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|e| !e.attempted));
    for entry in &entries {
        assert_eq!(
            service.backend.job(&entry.job).await.unwrap().state,
            JobState::Ready
        );
        assert!(
            service.backend.start(&entry.job).await.is_err(),
            "Bed check still required"
        );
    }
    assert!(service
        .backend
        .printers()
        .await
        .unwrap()
        .iter()
        .all(|p| p.state == crate::backend::PrinterState::Idle));
    let result = super::super::start(
        State(service.clone()),
        Path(entries[0].job.clone()),
        HeaderMap::new(),
        Request::new(axum::body::Body::empty()),
    )
    .await;
    assert!(result.is_err(), "Start still requires a fresh confirmation");
    assert!(queue::dispatch(
        State(service.clone()),
        Path(entries[0].id.clone()),
        HeaderMap::new(),
        Request::new(axum::body::Body::empty())
    )
    .await
    .is_err());
    assert!(
        !data.join("history.jsonl").exists(),
        "Watching sends no machine action"
    );
}

#[tokio::test]
async fn inbox_failed_move_and_crash_after_queue_save_do_not_add_again() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("queued"), b"blocks moving").unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let folder = folder(&exports, "move");
    let worker = io::Worker::new().unwrap();
    let mut service = app(&data);
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert!(tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report
    )
    .await
    .is_err());
    assert_eq!(service.queue.lock().await.len(), 1);
    // Simulate a crash after the queue commit but before marking the write-ahead receipt.
    ledger.as_mut().unwrap().records[0].queued = false;
    ledger
        .as_ref()
        .unwrap()
        .save(&data.join("inbox-test.json"))
        .await
        .unwrap();
    drop(service);
    service = app(&data);
    *service.initialized.lock().await = false;
    ledger = None;
    previous.clear();
    tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert!(tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report
    )
    .await
    .is_err());
    assert_eq!(service.queue.lock().await.len(), 1);
    // A failed move remains deduplicated across later looks and another restart.
    assert!(tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report
    )
    .await
    .is_err());
    assert_eq!(service.queue.lock().await.len(), 1);
}

#[tokio::test]
async fn inbox_refusal_is_once_until_changed_and_unknown_state_fields_are_allowed() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("part.3mf"), b"broken").unwrap();
    let service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    let state = data.join("inbox-test.json");
    let before = std::fs::read(&state).unwrap();
    tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&state).unwrap(), before);
    assert_eq!(report.refused.len(), 1);
    let mut value: serde_json::Value = serde_json::from_slice(&before).unwrap();
    value["future"] = true.into();
    std::fs::write(&state, value.to_string()).unwrap();
    assert!(Ledger::load(&state).await.is_ok());
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 1);
    assert!(report.refused.is_empty());
    assert!(!exports.join("part.3mf.not-queued.txt").exists());
    ledger = None;
    std::fs::write(&state, b"{bad").unwrap();
    assert!(tick(
        &service,
        &folder,
        &worker,
        &mut ledger,
        &mut previous,
        &mut report
    )
    .await
    .is_err());
    assert_eq!(service.queue.lock().await.len(), 1);
}

#[tokio::test]
async fn inbox_hung_filesystem_does_not_block_controls_or_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let service = app(root.path());
    let worker = Arc::new(io::Worker::new().unwrap());
    let (release, blocked) = std::sync::mpsc::channel();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let reading = tokio::spawn({
        let worker = worker.clone();
        async move {
            worker
                .run(move || {
                    entered.send(()).unwrap();
                    blocked.recv().unwrap();
                    Ok(())
                })
                .await
        }
    });
    ready.await.unwrap();
    assert!(
        worker.run(|| Ok(())).await.is_err(),
        "A hung folder must not create more work"
    );
    // No service lock is held by folder I/O; the actual safety backend remains usable.
    for control in ["stop", "cancel", "start"] {
        let response = tokio::time::timeout(Duration::from_millis(500), async {
            match control {
                "stop" => service
                    .backend
                    .stop("missing", "execution", "", None)
                    .await
                    .map(|_| ()),
                "cancel" => service.backend.cancel("missing").await.map(|_| ()),
                _ => service.backend.start("missing").await.map(|_| ()),
            }
        })
        .await;
        assert!(response.is_ok(), "{control} was held by folder I/O");
    }
    tokio::time::timeout(Duration::from_millis(500), service.backend.shutdown())
        .await
        .unwrap()
        .unwrap();
    release.send(()).unwrap();
    reading.await.unwrap().unwrap();
}

#[test]
fn inbox_configuration_limits_and_report_fields() {
    for section in [
        "path='relative'\nprinter='demo'",
        "path='/absolute'\nprinter='missing'",
        "path='/absolute'\nprinter='demo'\ncopies=0",
        "path='/absolute'\nprinter='demo'\ndone='delete'",
    ] {
        assert!(
            crate::config::Config::from_text(&format!("{FARM}\n[[folders]]\n{section}"), None)
                .is_err()
        );
    }
    let root = tempfile::tempdir().unwrap();
    let section = format!(
        "\n[[folders]]\npath='{}'\nprinter='any'\n",
        root.path().display()
    );
    assert!(crate::config::Config::from_text(&format!("{FARM}{section}"), None).is_ok());
    assert!(
        crate::config::Config::from_text(&format!("{FARM}{}", section.repeat(2)), None).is_err()
    );
    assert!(
        crate::config::Config::from_text(&format!("{FARM}{}", section.repeat(9)), None).is_err()
    );
    crate::api_field_docs::assert_fields(
        &Report {
            folder: 1,
            name: "exports".into(),
            last_look: Some(1),
            message: Some("Check permissions.".into()),
            ..Default::default()
        },
        "### Watched folder fields",
    );
    crate::api_field_docs::assert_fields(
        &Refusal {
            name: "part.3mf".into(),
            reason: "Choose a valid file.".into(),
        },
        "### Watched folder refusal fields",
    );
}

#[test]
fn inbox_scan_skips_links_hidden_temporary_subfolders_and_caps_work() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    for name in [".hidden.3mf", "~temporary.3mf", "part.3mf.tmp", "good.3mf"] {
        std::fs::write(exports.join(name), model()).unwrap();
    }
    std::fs::create_dir(exports.join("nested.3mf")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(exports.join("good.3mf"), exports.join("link.3mf")).unwrap();
    let files = io::scan(&exports, &data).unwrap();
    assert_eq!(files.len(), 1);
    assert!(io::read(&exports, &files[0], 1).is_err());
    std::fs::write(exports.join("good.3mf"), b"changed").unwrap();
    assert_eq!(
        io::read(&exports, &files[0], 200 << 20).unwrap_err(),
        io::CHANGED
    );
    assert!(io::scan(&data, &data).is_err());
    for index in 0..256 {
        std::fs::write(exports.join(format!("{index}.3mf")), b"x").unwrap();
    }
    assert!(io::scan(&exports, &data).is_err());
}
