//! Bounded farm-load regression using production routing and loopback protocols.
use super::*;
use std::time::{Duration, Instant};
use tower::ServiceExt as _;

async fn post(app: &Router, path: &str, body: Value) -> (u16, Value) {
    let reply = app
        .clone()
        .oneshot(
            axum::http::Request::post(path)
                .header("content-type", "application/json")
                .header("Plugin-Confirmation", "a".repeat(64))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let code = reply.status().as_u16();
    let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20)
        .await
        .unwrap();
    (code, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn confirmed_stop_begins_within_four_seconds_on_busy_farm() {
    tokio::time::timeout(Duration::from_secs(180), exercise())
        .await
        .unwrap();
}

async fn exercise() {
    let mut prusa = Vec::new();
    let mut moon = Vec::new();
    let mut config: Config = toml::from_str("[backend]\nkind='printers'").unwrap();
    // Keep the queue fixture's conventional target ID on a separate printer.
    for i in 0..32 {
        let f = Fake::new().await;
        let mut c = f.config();
        c.printers[0].id = if i == 31 {
            "test".into()
        } else {
            format!("p{i}")
        };
        if i == 0 {
            config = c;
        } else {
            config.printers.extend(c.printers);
        }
        prusa.push(f);
        let f = farm_moonraker::Fake::new().await;
        let mut c = f.config();
        c.printers[0].id = format!("m{i}");
        config.printers.extend(c.printers);
        moon.push(f);
    }
    assert_eq!(config.printers.len(), 64);
    let root = tempfile::tempdir().unwrap();
    let raw = Arc::new(Printers::new(config).unwrap());
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = root.path().into();
    settings.storage.min_free = 0;
    let (app, safety) = dutchman_print::router_with_shutdown(raw.clone(), settings);
    let input = slicer_input(root.path());
    safety
        .prepare("target", &input, "p0", Options::default())
        .await
        .unwrap();
    safety.clear("p0").await.unwrap();
    safety.start("target").await.unwrap();
    // Nine direct uploads plus the queue dispatch below make ten held uploads.
    for (i, f) in prusa.iter().enumerate().take(10).skip(1) {
        safety
            .prepare(
                &format!("upload{i}"),
                &input,
                &format!("p{i}"),
                Options::default(),
            )
            .await
            .unwrap();
        safety.clear(&format!("p{i}")).await.unwrap();
        f.shared.machine.lock().await.block_upload = true;
    }
    safety.flush_history().await;
    let mut uploads = tokio::task::JoinSet::new();
    for (i, f) in prusa.iter().enumerate().take(10).skip(1) {
        let backend = safety.clone();
        uploads.spawn(async move { backend.start(&format!("upload{i}")).await });
        f.shared.entered.notified().await;
    }
    prusa[31].shared.machine.lock().await.block_upload = true;
    let queue_backend = Arc::new(concurrent::QueuePreparation(raw.clone()));
    let model = std::fs::read(&input).unwrap();
    let queue = tokio::spawn(async move { concurrent::queue_pair(queue_backend, &model).await });
    prusa[31].shared.entered.notified().await;
    assert!(!queue.is_finished(), "queue dispatch must be in progress");
    assert_eq!(uploads.len(), 9);

    let mut polls = tokio::task::JoinSet::new();
    let (ready, mut polled) = tokio::sync::mpsc::channel(64);
    for id in (0..32)
        .map(|i| {
            if i == 31 {
                "test".into()
            } else {
                format!("p{i}")
            }
        })
        .chain((0..32).map(|i| format!("m{i}")))
    {
        let backend = raw.clone();
        let ready = ready.clone();
        polls.spawn(async move {
            backend.printer(&id).await.unwrap();
            ready.send(()).await.unwrap();
            loop {
                backend.printer(&id).await.unwrap();
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        });
    }
    for _ in 0..64 {
        polled.recv().await.unwrap();
    }
    let stalled_history = stalled_save::StalledSave::new(root.path().join("history-pending.new"));
    // Preparing further records starts real durable history checkpoints. Each one gives up after
    // its own time limit, so several keep history saving on a busy test machine too.
    for i in 10..14 {
        safety
            .prepare(
                &format!("history{i}"),
                &input,
                &format!("p{i}"),
                Options::default(),
            )
            .await
            .unwrap();
    }
    let history_backend = safety.clone();
    let history = tokio::spawn(async move { history_backend.flush_history().await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!history.is_finished(), "history must be saving during Stop");

    let (code, confirmation) = post(
        &app,
        "/api/v1/confirmations",
        json!({"action":"stop","printer":"p0"}),
    )
    .await;
    assert_eq!(code, 201, "{confirmation}");
    let began = Instant::now();
    let request = tokio::spawn(async move {
        post(
            &app,
            "/api/v1/printers/p0/stop",
            json!({"confirmation":confirmation["id"]}),
        )
        .await
    });
    let received = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let m = prusa[0].shared.machine.lock().await;
            if let Some(record) = m
                .records
                .iter()
                .find(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
            {
                break record.received;
            }
            drop(m);
            // Looking without a pause would take the processor from the Stop it waits for.
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let latency = received.duration_since(began);
    eprintln!("64-printer farm Stop received after {latency:?}");
    assert!(latency < Duration::from_secs(4));
    assert!(!history.is_finished());
    assert!(!queue.is_finished());
    assert!(
        uploads.try_join_next().is_none(),
        "uploads must still be held"
    );
    drop(stalled_history);
    for f in prusa.iter().skip(1).take(9).chain(prusa.iter().skip(31)) {
        f.shared.release.notify_one();
    }
    while let Some(result) = uploads.join_next().await {
        result.unwrap().unwrap();
    }
    queue.await.unwrap();
    history.await.unwrap();
    let (code, body) = request.await.unwrap();
    assert_eq!(code, 200, "{body}");
    polls.abort_all();
    while polls.join_next().await.is_some() {}
    assert_eq!(
        prusa[0]
            .shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|r| r.method == Method::DELETE && r.path.starts_with("/api/v1/job/"))
            .count(),
        1
    );
    drop(moon);
}
