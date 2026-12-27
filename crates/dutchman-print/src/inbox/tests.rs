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
#[allow(clippy::too_many_arguments)]
async fn tick(
    app: &Shared,
    folder: &Folder,
    worker: &io::Worker,
    pending: &mut Pending,
    ledger: &mut Option<Ledger>,
    previous: &mut BTreeMap<String, io::Stamp>,
    report: &mut Report,
) -> Result<(), String> {
    let baseline = previous.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        *previous = baseline.clone();
        look(app, folder, worker, pending, ledger, previous, report).await?;
        if !pending.active() {
            return Ok(());
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Inbox did not finish reading"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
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
    let mut pending = Pending::default();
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
        &mut pending,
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
        &mut pending,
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
            &mut pending,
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
            &mut pending,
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
    let mut pending = Pending::default();
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    tick(
        &service,
        &folder,
        &worker,
        &mut pending,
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
        &mut pending,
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
        .save(&state_path(
            &data,
            &std::fs::canonicalize(&exports).unwrap(),
        ))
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
        &mut pending,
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
        &mut pending,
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
        &mut pending,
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
    let mut pending = Pending::default();
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    let state = state_path(&data, &std::fs::canonicalize(&exports).unwrap());
    let before = std::fs::read(&state).unwrap();
    tick(
        &service,
        &folder,
        &worker,
        &mut pending,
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
            &mut pending,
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
        &mut pending,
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
            waiting_reasons: vec![Refusal {
                name: "part.3mf".into(),
                reason: "The disk is busy. Wait for the next attempt.".into(),
            }],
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
    let files = io::scan(&std::fs::canonicalize(&exports).unwrap(), &data).unwrap();
    assert_eq!(files.len(), 1);
    assert!(test_read(&exports, &files[0], 1).is_err());
    std::fs::write(exports.join("good.3mf"), b"changed").unwrap();
    assert_eq!(
        test_read(&exports, &files[0], 200 << 20)
            .unwrap_err()
            .reason(),
        io::CHANGED
    );
    assert!(io::scan(&data, &data).is_err());
    for index in 0..256 {
        std::fs::write(exports.join(format!("{index}.3mf")), b"x").unwrap();
    }
    assert!(io::scan(&std::fs::canonicalize(&exports).unwrap(), &data).is_err());
}

fn test_read(
    path: &std::path::Path,
    file: &io::Seen,
    limit: u64,
) -> Result<io::ReadFile, io::ReadError> {
    let (progress, _) = tokio::sync::watch::channel(std::time::Instant::now());
    io::read(
        &std::fs::canonicalize(path).unwrap(),
        file,
        limit,
        &progress,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

struct SlowChunks {
    bytes: Cursor<Vec<u8>>,
    chunk: usize,
    pause: Duration,
}
impl std::io::Read for SlowChunks {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(self.pause);
        let count = buffer.len().min(self.chunk);
        std::io::Read::read(&mut self.bytes, &mut buffer[..count])
    }
}

#[tokio::test]
async fn inbox_progressing_read_queues_once_and_small_file_does_not_wait() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    for name in ["a-slow.3mf", "b-small.3mf"] {
        std::fs::write(exports.join(name), model()).unwrap();
    }
    let service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending {
        idle: Some(Duration::from_millis(150)),
        ..Default::default()
    };
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    tick(
        &service,
        &folder,
        &worker,
        &mut pending,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    let seen = io::scan(&std::fs::canonicalize(&exports).unwrap(), &data)
        .unwrap()
        .remove(0);
    let proof = test_read(&std::fs::canonicalize(&exports).unwrap(), &seen, 1 << 20).unwrap();
    let size = proof.bytes.len();
    let started = std::time::Instant::now();
    assert!(pending
        .start(&seen, move |progress, cancel| {
            let mut chunks = SlowChunks {
                bytes: Cursor::new(proof.bytes),
                chunk: size.div_ceil(6),
                pause: Duration::from_millis(40),
            };
            let bytes = io::read_chunks(&mut chunks, 1 << 20, progress, cancel)?;
            Ok(io::ReadFile {
                bytes,
                hash: proof.hash,
                identity: proof.identity,
            })
        })
        .is_none());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut small_went_first = false;
    loop {
        look(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
        if report.queued.contains(&"b-small.3mf".to_owned())
            && report.waiting.contains(&"a-slow.3mf".to_owned())
        {
            small_went_first = true;
            assert!(report
                .waiting_reasons
                .iter()
                .any(|r| r.name == "a-slow.3mf"));
        }
        if service.queue.lock().await.len() == 2 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        started.elapsed() > Duration::from_millis(150),
        "Progress must extend the idle deadline"
    );
    assert!(small_went_first);
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 2);
    assert!(report.refused.is_empty());
}

#[tokio::test]
async fn inbox_busy_upload_and_full_storage_retry_without_refusal_notes() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let mut service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending {
        retry: Some(Duration::from_millis(10)),
        ..Default::default()
    };
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    let upload = service
        .uploads
        .acquire_many(service.uploads.available_permits() as u32)
        .await
        .unwrap();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert!(service.queue.lock().await.is_empty());
    assert_eq!(report.waiting, ["part.3mf"]);
    assert!(!report.waiting_reasons.is_empty());
    assert!(report.refused.is_empty());
    assert!(!exports.join("part.3mf.not-queued.txt").exists());
    drop(upload);
    // The storage guard gives the same temporary HTTP status as an actually full disk.
    Arc::get_mut(&mut service).unwrap().config.storage.min_free = u64::MAX;
    tokio::time::sleep(Duration::from_millis(15)).await;
    tick(
        &service,
        &folder,
        &worker,
        &mut pending,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    assert!(service.queue.lock().await.is_empty());
    assert_eq!(report.waiting, ["part.3mf"]);
    assert!(report.refused.is_empty());
    assert!(!exports.join("part.3mf.not-queued.txt").exists());
    Arc::get_mut(&mut service).unwrap().config.storage.min_free = 0;
    tokio::time::sleep(Duration::from_millis(25)).await;
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 1);
    assert!(report.waiting.is_empty());
    assert!(!exports.join("part.3mf.not-queued.txt").exists());
}

#[tokio::test]
async fn inbox_idle_read_does_not_hold_listing_other_files_controls_or_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    for name in ["a-blocked.3mf", "b-small.3mf"] {
        std::fs::write(exports.join(name), model()).unwrap();
    }
    let service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending {
        idle: Some(Duration::from_millis(10)),
        retry: Some(Duration::from_millis(1)),
        ..Default::default()
    };
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    tick(
        &service,
        &folder,
        &worker,
        &mut pending,
        &mut ledger,
        &mut previous,
        &mut report,
    )
    .await
    .unwrap();
    let seen = io::scan(&std::fs::canonicalize(&exports).unwrap(), &data)
        .unwrap()
        .remove(0);
    let (release, blocked) = std::sync::mpsc::channel();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let (exited, exit) = tokio::sync::oneshot::channel();
    assert!(pending
        .start(&seen, move |_, cancel| {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            assert!(cancel.load(std::sync::atomic::Ordering::SeqCst));
            exited.send(()).unwrap();
            Err(io::ReadError::Temporary(io::SLOW.into()))
        })
        .is_none());
    ready.await.unwrap();
    tokio::time::sleep(Duration::from_millis(15)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        look(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
        if service.queue.lock().await.len() == 1 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(report
        .waiting_reasons
        .iter()
        .any(|r| r.name == "a-blocked.3mf" && r.reason == io::SLOW));
    for control in ["stop", "cancel"] {
        tokio::time::timeout(Duration::from_millis(100), async {
            if control == "stop" {
                let _ = service.backend.stop("missing", "execution", "", None).await;
            } else {
                let _ = service.backend.cancel("missing").await;
            }
        })
        .await
        .unwrap();
    }
    tokio::time::timeout(Duration::from_millis(100), service.backend.shutdown())
        .await
        .unwrap()
        .unwrap();
    drop(pending); // Dropping the service's read state must not join a blocked disk thread.
    release.send(()).unwrap();
    exit.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn inbox_parent_and_final_links_share_one_receipt_and_resolve_after_missing() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    let parent = root.path().join("home");
    let alias = root.path().join("alias");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::os::unix::fs::symlink(root.path(), &parent).unwrap();
    std::os::unix::fs::symlink(&exports, &alias).unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let service = app(&data);
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending::default();
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    for path in [parent.join("exports"), alias.clone(), exports.clone()] {
        let folder = folder(&path, "keep");
        ledger = None;
        previous.clear();
        pending.resolved = None;
        for _ in 0..2 {
            tick(
                &service,
                &folder,
                &worker,
                &mut pending,
                &mut ledger,
                &mut previous,
                &mut report,
            )
            .await
            .unwrap();
        }
        assert_eq!(service.queue.lock().await.len(), 1);
        let config = crate::config::Config::from_text(
            &format!(
                "{FARM}\n[[folders]]\npath='{}'\nprinter='demo'",
                path.display()
            ),
            None,
        )
        .unwrap();
        assert!(crate::inbox::inspect(&config).0.is_empty());
    }
    assert_eq!(
        std::fs::read_dir(&data)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("inbox-"))
            .count(),
        1
    );
    let private_link = root.path().join("private-link");
    std::os::unix::fs::symlink(&data, &private_link).unwrap();
    assert!(io::resolve(&private_link, &data).is_err());
    let claims = Arc::new(std::sync::Mutex::new(BTreeMap::new()));
    let first = Pending {
        claims: Some((claims.clone(), 0)),
        ..Default::default()
    };
    let second = Pending {
        claims: Some((claims, 1)),
        ..Default::default()
    };
    let resolved = io::resolve(&exports, &data).unwrap();
    first.claim(&resolved).unwrap();
    assert!(second.claim(&io::resolve(&alias, &data).unwrap()).is_err());
    let missing = root.path().join("missing");
    let folder = folder(&missing, "keep");
    pending.resolved = None;
    assert!(look(
        &service,
        &folder,
        &worker,
        &mut pending,
        &mut ledger,
        &mut previous,
        &mut report
    )
    .await
    .is_err());
    std::os::unix::fs::symlink(&exports, &missing).unwrap();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 1);
}

#[test]
fn inbox_temporary_statuses_and_retry_delays_are_typed_and_bounded() {
    assert!(temporary_status(StatusCode::SERVICE_UNAVAILABLE));
    assert!(temporary_status(StatusCode::INSUFFICIENT_STORAGE));
    assert!(temporary_status(StatusCode::TOO_MANY_REQUESTS));
    assert!(!temporary_status(StatusCode::BAD_REQUEST));
    assert!(!temporary_status(StatusCode::PAYLOAD_TOO_LARGE));
    assert!(!temporary_status(StatusCode::CONFLICT));
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let file = io::scan(&std::fs::canonicalize(&exports).unwrap(), &data)
        .unwrap()
        .remove(0);
    let mut pending = Pending::default();
    pending.retry(&file, "The disk is busy. Wait for the next attempt.".into());
    assert_eq!(
        pending.retry_delay(&file.name),
        Some(Duration::from_secs(3))
    );
    pending.retry(&file, "The disk is busy. Wait for the next attempt.".into());
    assert_eq!(
        pending.retry_delay(&file.name),
        Some(Duration::from_secs(6))
    );
    for _ in 0..32 {
        pending.retry(&file, "The disk is busy. Wait for the next attempt.".into());
    }
    assert!(pending.waiting(&file).is_some());
    assert_eq!(
        pending.retry_delay(&file.name),
        Some(Duration::from_secs(180))
    );
    pending.retain(&[]);
    assert!(pending.waiting(&file).is_none());
}

#[tokio::test(start_paused = true)]
async fn inbox_any_printer_list_timeout_and_missing_preparation_printer_are_temporary() {
    let root = tempfile::tempdir().unwrap();
    let folder = folder(root.path(), "keep");
    let folder = Folder {
        printer: "any".into(),
        ..folder
    };
    let stalled = super::super::coverage_tests::app_with(
        root.path(),
        Arc::new(crate::backend::coverage_tests::Matching { stall: true }),
    );
    let outcome = prepare(&stalled, &folder, "part.3mf", model()).await;
    assert!(outcome.err().unwrap().temporary);
    let unavailable = super::super::coverage_tests::app(root.path());
    let outcome = prepare(&unavailable, &folder, "part.3mf", model()).await;
    assert!(outcome.err().unwrap().temporary);
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    let marker = Preparation::default();
    marker.failed(&Error::Unavailable);
    assert!(!marker.0.load(std::sync::atomic::Ordering::SeqCst));
    marker.failed(&Error::Failed(
        "The slicer refused the file. Check its settings.".into(),
    ));
    assert!(marker.0.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn inbox_explicit_queue_busy_response_retries_same_job_once() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("one.3mf"), model()).unwrap();
    let service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending {
        retry: Some(Duration::from_millis(10)),
        ..Default::default()
    };
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    {
        let mut entries = service.queue.lock().await;
        let entry = entries[0].clone();
        entries.resize(5000, entry);
    }
    std::fs::write(exports.join("two.3mf"), model()).unwrap();
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    let record = ledger
        .as_ref()
        .unwrap()
        .records
        .iter()
        .find(|r| r.name == "two.3mf")
        .unwrap();
    let job = record.job.clone().unwrap();
    assert!(record.retry_queue);
    assert_eq!(report.waiting, ["two.3mf"]);
    assert!(report.refused.is_empty());
    assert!(!exports.join("two.3mf.not-queued.txt").exists());
    service.queue.lock().await.truncate(1);
    // The receipt records an explicit no-add response, so restart can safely retry.
    ledger = None;
    previous.clear();
    pending = Pending::default();
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    let entries = service.queue.lock().await;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries.iter().filter(|e| e.job == job).count(), 1);
    assert!(!exports.join("two.3mf.not-queued.txt").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn inbox_windows_exporter_sharing_violation_waits_then_queues_once() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let exporter = std::fs::OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(exports.join("part.3mf"))
        .unwrap();
    let service = app(&data);
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let mut pending = Pending {
        retry: Some(Duration::from_millis(10)),
        ..Default::default()
    };
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    for _ in 0..2 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(report.waiting, ["part.3mf"]);
    assert!(report.refused.is_empty());
    assert!(!exports.join("part.3mf.not-queued.txt").exists());
    drop(exporter);
    tokio::time::sleep(Duration::from_millis(15)).await;
    for _ in 0..3 {
        tick(
            &service,
            &folder,
            &worker,
            &mut pending,
            &mut ledger,
            &mut previous,
            &mut report,
        )
        .await
        .unwrap();
    }
    assert_eq!(service.queue.lock().await.len(), 1);
}

#[tokio::test]
async fn inbox_resolved_record_load_preserves_legacy_receipts_and_rejects_damage() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join("legacy.json");
    let canonical = root.path().join("resolved.json");
    let exports = root.path().join("exports");
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let seen = io::scan(&std::fs::canonicalize(&exports).unwrap(), &data)
        .unwrap()
        .remove(0);
    let read = test_read(&exports, &seen, 1 << 20).unwrap();
    let ledger = Ledger {
        records: vec![Record {
            name: seen.name,
            hash: read.hash,
            stamp: seen.stamp,
            job: None,
            queued: true,
            moved: false,
            reason: None,
            retry_queue: false,
            identity: Some(read.identity),
        }],
        folder: None,
    };
    ledger.save(&legacy).await.unwrap();
    let loaded = Ledger::load_with_legacy(&canonical, &legacy).await.unwrap();
    assert_eq!(loaded.records.len(), 1);
    assert!(loaded.records[0].queued);
    std::fs::write(&legacy, b"{damaged").unwrap();
    assert!(Ledger::load_with_legacy(&canonical, &legacy).await.is_err());
    // Once the resolved record exists, obsolete legacy files cannot override it.
    ledger.save(&canonical).await.unwrap();
    assert_eq!(
        Ledger::load_with_legacy(&canonical, &legacy)
            .await
            .unwrap()
            .records
            .len(),
        1
    );
}

#[tokio::test]
async fn inbox_unmounted_drive_and_new_dates_do_not_queue_kept_exports_again() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    let away = root.path().join("away");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&exports).unwrap();
    let folder = folder(&exports, "keep");
    let worker = io::Worker::new().unwrap();
    let service = app(&data);
    let mut pending = Pending::default();
    let (mut ledger, mut previous, mut report) = (None, BTreeMap::new(), Report::default());
    macro_rules! looks {
        ($count:expr) => {
            for _ in 0..$count {
                tick(
                    &service,
                    &folder,
                    &worker,
                    &mut pending,
                    &mut ledger,
                    &mut previous,
                    &mut report,
                )
                .await
                .unwrap();
            }
        };
    }
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    looks!(2);
    assert_eq!(service.queue.lock().await.len(), 1);

    // Another, empty folder at the same path, also across a restart: nothing is forgotten.
    std::fs::rename(&exports, &away).unwrap();
    std::fs::create_dir(&exports).unwrap();
    looks!(2);
    ledger = None;
    previous.clear();
    looks!(2);
    std::fs::remove_dir(&exports).unwrap();
    std::fs::rename(&away, &exports).unwrap();
    looks!(3);
    assert_eq!(service.queue.lock().await.len(), 1);

    // The same contents with a new date are read once more, then recognized by their date.
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    let dated = std::fs::File::options()
        .write(true)
        .open(exports.join("part.3mf"))
        .unwrap();
    dated
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(dated);
    looks!(2);
    assert_eq!(service.queue.lock().await.len(), 1);
    assert_eq!(
        ledger.as_ref().unwrap().records[0].stamp,
        previous["part.3mf"]
    );

    // Removed on purpose while the folder stays: a later copy is a new request.
    std::fs::remove_file(exports.join("part.3mf")).unwrap();
    looks!(1);
    std::fs::write(exports.join("part.3mf"), model()).unwrap();
    looks!(2);
    assert_eq!(service.queue.lock().await.len(), 2);

    // A different folder that has files is used, and its first look forgets nothing.
    std::fs::rename(&exports, &away).unwrap();
    std::fs::create_dir(&exports).unwrap();
    std::fs::write(exports.join("other.3mf"), model()).unwrap();
    looks!(2);
    assert_eq!(service.queue.lock().await.len(), 3);
}
