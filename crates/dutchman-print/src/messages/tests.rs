use super::*;
use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode},
};
use tokio::sync::mpsc;
static TEST_IO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn settings() -> Settings {
    Settings {
        config: toml::from_str("kind='webhook'\naddress='http://127.0.0.1:9/events'\n").unwrap(),
        printers: HashMap::from([("bench".into(), "Bench".into())]),
    }
}
fn event(n: usize) -> Event {
    Event {
        event: "done".into(),
        printer_id: "bench".into(),
        printer_name: "Bench".into(),
        job_name: Some(format!("synthetic-{n}.gcode")),
        outcome: "done".into(),
        time: history::now(),
        duration_seconds: Some(60),
        job_id: None,
    }
}
struct Captured {
    headers: HeaderMap,
    body: Bytes,
}
struct Mock {
    address: axum::http::Uri,
    received: mpsc::Receiver<Captured>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn mock(statuses: Vec<StatusCode>) -> Mock {
    use axum::response::IntoResponse as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/events", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let (send, received) = mpsc::channel(16);
    let counter = Arc::new(AtomicUsize::new(0));
    let statuses = Arc::new(statuses);
    let app = axum::Router::new().route(
        "/events",
        axum::routing::post(move |headers: HeaderMap, body: Bytes| {
            let (send, counter, statuses) = (send.clone(), counter.clone(), statuses.clone());
            async move {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let status = statuses.get(n).copied().unwrap_or(StatusCode::OK);
                send.send(Captured { headers, body }).await.unwrap();
                let mut response = (status, "{\"ok\":true}").into_response();
                response
                    .headers_mut()
                    .insert("retry-after", "1".parse().unwrap());
                response
                    .headers_mut()
                    .insert("location", "http://192.0.2.1/never-follow".parse().unwrap());
                response
            }
        }),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Mock {
        address,
        received,
        task,
    }
}
async fn captured(mock: &mut Mock) -> Captured {
    tokio::time::timeout(Duration::from_secs(2), mock.received.recv())
        .await
        .unwrap()
        .unwrap()
}
fn synthetic_png() -> Vec<u8> {
    // A synthetic signature is enough for the transport test; no image decoder is used.
    [crate::thumbnail::PNG, b"synthetic-test-only"].concat()
}
#[tokio::test]
async fn each_kind_has_a_local_mock_and_retry() {
    let _io = TEST_IO.lock().await;
    for kind in ["ntfy", "discord", "slack", "telegram", "webhook"] {
        let mut server = mock(vec![StatusCode::TOO_MANY_REQUESTS, StatusCode::OK]).await;
        let mut config = settings().config;
        config.kind = kind.into();
        config.token = Some("synthetic-token".into());
        if kind == "telegram" {
            config.address = "synthetic-chat".into();
        }
        transport::send_to(
            &config,
            "marked synthetic test",
            None,
            server.address.clone(),
        )
        .await
        .unwrap();
        for _ in 0..2 {
            let request = captured(&mut server).await;
            if kind == "ntfy" {
                assert_eq!(request.body.as_ref(), b"marked synthetic test");
            } else {
                let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                let field = if kind == "discord" { "content" } else { "text" };
                assert_eq!(body[field], "marked synthetic test");
                if kind == "telegram" {
                    assert_eq!(body["chat_id"], "synthetic-chat");
                    assert!(!request.headers.contains_key("authorization"));
                } else {
                    assert_eq!(request.headers["authorization"], "Bearer synthetic-token");
                }
                if kind == "discord" {
                    assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
                }
            }
        }
    }
}
#[tokio::test]
async fn previews_are_opt_in_and_sent_only_to_supporting_kinds() {
    let _io = TEST_IO.lock().await;
    for kind in ["ntfy", "discord", "telegram", "webhook"] {
        let mut server = mock(vec![StatusCode::OK]).await;
        let mut config = settings().config;
        config.kind = kind.into();
        config.token = Some("synthetic-token".into());
        if kind == "telegram" {
            config.address = "synthetic-chat".into();
        }
        let png = synthetic_png();
        transport::send_to(&config, "picture test", Some(&png), server.address.clone())
            .await
            .unwrap();
        assert!(!captured(&mut server)
            .await
            .body
            .windows(png.len())
            .any(|s| s == png.as_slice()));
        config.preview = true;
        transport::send_to(&config, "picture test", Some(&png), server.address.clone())
            .await
            .unwrap();
        let request = captured(&mut server).await;
        assert!(request.body.windows(png.len()).any(|s| s == png.as_slice()));
        if kind == "ntfy" {
            assert_eq!(request.headers["content-type"], "image/png");
            assert_eq!(request.headers["message"], "picture test");
        } else {
            assert!(request.headers["content-type"]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary="));
        }
    }
}
#[tokio::test]
async fn redirects_and_permanent_refusals_are_not_retried() {
    let _io = TEST_IO.lock().await;
    for status in [StatusCode::FOUND, StatusCode::BAD_REQUEST] {
        let mut server = mock(vec![status]).await;
        assert!(
            transport::send_to(&settings().config, "test", None, server.address.clone())
                .await
                .is_err()
        );
        captured(&mut server).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), server.received.recv())
                .await
                .is_err()
        );
    }
}
#[tokio::test]
async fn retries_stop_after_three_attempts() {
    let _io = TEST_IO.lock().await;
    let mut server = mock(vec![StatusCode::SERVICE_UNAVAILABLE; 3]).await;
    assert!(
        transport::send_to(&settings().config, "test", None, server.address.clone())
            .await
            .is_err()
    );
    for _ in 0..3 {
        captured(&mut server).await;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.received.recv())
            .await
            .is_err()
    );
}
#[test]
fn bounded_queue_and_summary_keep_latest_details() {
    let root = tempfile::tempdir().unwrap();
    let notifier = Notifier::new(settings(), root.path().into());
    for n in 0..120 {
        notifier.push(event(n));
    }
    assert_eq!(
        notifier
            .progress()
            .queues
            .values()
            .map(|q| q.events.len())
            .sum::<usize>(),
        100
    );
    let (last, count) = notifier.take_batch("messages").unwrap();
    assert_eq!(count, 100);
    assert_eq!(last.job_name.as_deref(), Some("synthetic-119.gcode"));
}
#[tokio::test]
async fn position_pending_and_damage_are_private_and_restart_safe() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let notifier = Notifier::new(settings(), root.path().into());
    notifier.push(event(1));
    assert!(notifier.save().await);
    let path = root.path().join(notifier.settings.config.state_file());
    let bytes = io::read(&path, 1 << 20, true).await.unwrap();
    let saved: Saved = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(saved.waiting.len(), 1);
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["future"] = true.into();
    assert!(serde_json::from_value::<Saved>(value).is_ok());
    let restored = Arc::new(Notifier::new(settings(), root.path().into()));
    restored.restore().await;
    let (pending, count) = restored.take_batch("messages").unwrap();
    assert_eq!(count, 1);
    assert_eq!(pending.job_name.as_deref(), Some("synthetic-1.gcode"));
    assert!(restored.save().await);
    notifier.take_batch("messages").unwrap();
    assert!(notifier.save().await);
    let next = Arc::new(Notifier::new(settings(), root.path().into()));
    next.restore().await;
    assert!(next.take_batch("messages").is_none());
    io::write(&path, b"broken").await.unwrap();
    next.restore().await;
    assert!(next.progress().queues.is_empty());
}
#[tokio::test]
async fn private_files_resolve_without_disclosing_values() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut config = settings().config;
    let token = root.path().join("token");
    let address = root.path().join("address");
    io::write(&token, b"synthetic-token\n").await.unwrap();
    io::write(&address, b"http://127.0.0.1:9/events\n")
        .await
        .unwrap();
    config.address.clear();
    config.address_file = Some(address);
    config.token_file = Some(token.clone());
    assert_eq!(
        config.resolved().await.unwrap().token.as_deref(),
        Some("synthetic-token")
    );
    let summary = serde_json::to_string(&config.summary()).unwrap();
    assert!(
        !summary.contains("synthetic-token")
            && !summary.contains("127.0.0.1")
            && !summary.contains("address")
    );
    std::fs::write(&token, vec![b'x'; 4097]).unwrap();
    assert!(!config
        .resolved()
        .await
        .err()
        .unwrap()
        .contains(&"x".repeat(20)));
}
#[test]
fn diagnostic_redaction() {
    let text = "[backend]\nkind='simulated'\n[[messages]]\nkind='private-secret'\naddress='https://secret.example/token'\ntoken='secret-token'";
    let error = crate::config::Config::from_text(text, None).err().unwrap();
    for secret in ["private-secret", "secret.example", "secret-token"] {
        assert!(!error.contains(secret));
    }
}
#[tokio::test]
async fn optional_preview_reads_only_valid_local_job_paths() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut config = settings().config;
    let id = "a".repeat(32);
    std::fs::create_dir(root.path().join(&id)).unwrap();
    io::write(
        &root.path().join("saved.json"),
        serde_json::to_string(&serde_json::json!({id.clone(): {"files": null}}))
            .unwrap()
            .as_bytes(),
    )
    .await
    .unwrap();
    io::write(&root.path().join(&id).join("preview.png"), &synthetic_png())
        .await
        .unwrap();
    assert!(preview::load(&config, root.path(), Some(&id))
        .await
        .is_none());
    config.preview = true;
    assert_eq!(
        preview::load(&config, root.path(), Some(&id))
            .await
            .unwrap(),
        synthetic_png()
    );
    assert!(preview::load(&config, root.path(), Some("../private"))
        .await
        .is_none());
}
#[test]
fn stalled_message_io_does_not_hold_runtime_shutdown() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _io = runtime.block_on(TEST_IO.lock());
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    runtime.block_on(async {
        assert!(tokio::time::timeout(
            Duration::from_millis(20),
            io::run(move || {
                let _ = blocked.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        )
        .await
        .is_err());
    });
    let began = std::time::Instant::now();
    drop(runtime);
    assert!(began.elapsed() < Duration::from_secs(1));
    let _ = release.send(());
}

fn record() -> Record {
    serde_json::from_value(serde_json::json!({"printer":"bench", "printer_kind":"simulated", "job_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "job_name":"synthetic.gcode", "outcome":"done", "started_at":"2026-12-25T00:00:00Z", "ended_at":"2026-12-25T00:01:00Z", "duration_seconds":60})).unwrap()
}
#[tokio::test]
async fn ended_print_position_is_not_replayed_after_restart() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let notifier = Notifier::new(settings(), root.path().into());
    notifier.progress().seen.at = "2026-12-24T00:00:00Z".into();
    let record = record();
    assert!(notifier.take_records(std::slice::from_ref(&record)));
    assert!(notifier.take_batch("messages").is_some());
    assert!(notifier.save().await);
    let next = Arc::new(Notifier::new(settings(), root.path().into()));
    next.restore().await;
    assert!(!next.take_records(&[record]));
    assert!(next.take_batch("messages").is_none());
}
#[tokio::test]
async fn no_actions_wait_for_a_stalled_sender() {
    let _io = TEST_IO.lock().await;
    use crate::backend::{JobState, Options};
    use crate::simulated::{Simulated, WallClock};
    let root = tempfile::tempdir().unwrap();
    let config = crate::config::Config::from_text(
        "[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Synthetic'\n",
        None,
    )
    .unwrap();
    let backend = Arc::new(Simulated::new(config, Arc::new(WallClock)).unwrap());
    let service = crate::ServerConfig {
        storage: crate::StorageConfig {
            data_dir: root.path().into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let (app, safety) = crate::router_with_shutdown(backend, service);
    use tower::ServiceExt as _;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/v1/printers")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut message_settings = settings();
    message_settings.config.address = format!("http://{}/events", listener.local_addr().unwrap());
    let notifier = Arc::new(Notifier::new(message_settings, root.path().into()));
    let delivery = tokio::spawn(async move { notifier.run(&event(1)).await });
    let socket = tokio::time::timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    // This mock never replies. Only explicit test setup may start a simulated print.
    let file = root.path().join("synthetic.3mf");
    std::fs::write(&file, b"synthetic").unwrap();
    let id = "b".repeat(32);
    safety
        .prepare(&id, &file, "bench", Options::default())
        .await
        .unwrap();
    safety.clear("bench").await.unwrap();
    safety.start(&id).await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        safety.stop("bench", &id, "synthetic.3mf", None),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(safety.job(&id).await.unwrap().state, JobState::Cancelled);
    let cancel = "c".repeat(32);
    safety
        .prepare(&cancel, &file, "bench", Options::default())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), safety.cancel(&cancel))
        .await
        .unwrap()
        .unwrap();
    let service_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        crate::service::serve_until(service_listener, app, safety.as_ref(), async {}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!delivery.is_finished());
    delivery.abort();
    drop(socket);
}
#[tokio::test]
async fn hourly_wait_retains_a_summary() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut config = settings().config;
    let now = time::OffsetDateTime::now_utc();
    let minute = u16::from(now.hour()) * 60 + u16::from(now.minute());
    // End quiet hours at the current minute, so this is always immediately eligible.
    let end = format!("{:02}:{:02}", minute / 60, minute % 60);
    config.quiet = Some(format!("{end}-{end}"));
    config.per_hour = 1;
    let timestamp = now.unix_timestamp() - 3599;
    io::write(
        &root.path().join(format!("{}.rate", config.state_file())),
        serde_json::to_string(&serde_json::json!({"sent":[timestamp],"future":true}))
            .unwrap()
            .as_bytes(),
    )
    .await
    .unwrap();
    let notifier = Notifier::new(
        Settings {
            config,
            ..settings()
        },
        root.path().into(),
    );
    notifier.push(event(1));
    notifier.push(event(2));
    assert!(tokio::time::timeout(
        Duration::from_secs(5),
        policy::wait(&notifier.settings.config, root.path())
    )
    .await
    .unwrap());
    let (last, count) = notifier.take_batch("messages").unwrap();
    assert_eq!(count, 2);
    assert_eq!(last.job_name.as_deref(), Some("synthetic-2.gcode"));
}

#[tokio::test]
async fn config_check_has_no_message_secrets() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    io::write(&path, b"[backend]\nkind='simulated'\n[[messages]]\nkind='webhook'\naddress='https://private-message.example/secret-hook'\ntoken='synthetic-supersecret'\n").await.unwrap();
    let report = crate::config_check::check(&path, crate::config_check::ChosenBy::Flag, false);
    assert!(report.ok);
    let text = format!(
        "{}{}",
        report.summary(),
        serde_json::to_string(&report).unwrap()
    );
    for secret in [
        "private-message.example",
        "secret-hook",
        "synthetic-supersecret",
    ] {
        assert!(!text.contains(secret));
    }
    assert_eq!(report.messages.len(), 1);
}
#[tokio::test]
async fn ended_history_ignores_an_incomplete_tail() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut bytes = serde_json::to_vec(&record()).unwrap();
    bytes.extend_from_slice(b"\n{\"incomplete\":");
    io::write(&root.path().join("history.jsonl"), &bytes)
        .await
        .unwrap();
    assert_eq!(read_history(root.path()).await.unwrap().len(), 1);
}
#[test]
fn queue_empty_state_can_be_restored_with_unknown_fields() {
    let saved = Saved {
        seen: Seen {
            key: String::new(),
            at: history::now(),
        },
        queue_active: Some(true),
        attention: BTreeMap::new(),
        waiting: Vec::new(),
    };
    let mut value = serde_json::to_value(saved).unwrap();
    value["future"] = true.into();
    assert_eq!(
        serde_json::from_value::<Saved>(value).unwrap().queue_active,
        Some(true)
    );
}

#[tokio::test]
async fn quiet_hours_collect_without_consuming_pending_events() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let now = policy::local_now();
    let start = u16::from(now.hour()) * 60 + u16::from(now.minute());
    let end = (start + 2) % 1440;
    let mut settings = settings();
    settings.config.quiet = Some(format!(
        "{:02}:{:02}-{:02}:{:02}",
        start / 60,
        start % 60,
        end / 60,
        end % 60
    ));
    let notifier = Notifier::new(settings, root.path().into());
    notifier.push(event(1));
    notifier.push(event(2));
    assert!(tokio::time::timeout(
        Duration::from_millis(100),
        policy::wait(&notifier.settings.config, root.path())
    )
    .await
    .is_err());
    assert!(notifier.save().await);
    let saved: Saved = serde_json::from_slice(
        &io::read(
            &root.path().join(notifier.settings.config.state_file()),
            1 << 20,
            false,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved.waiting.len(), 2);
    assert_eq!(notifier.take_batch("messages").unwrap().1, 2);
}

#[tokio::test]
async fn queue_empty_after_restart_is_announced_once() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let before = Notifier::new(settings(), root.path().into());
    assert!(before.take_queue(&[QueueRow {
        target: "bench".into()
    }]));
    assert!(before.save().await);
    let next = Arc::new(Notifier::new(settings(), root.path().into()));
    next.restore().await;
    assert!(next.take_queue(&[]));
    let (event, count) = next.take_batch("messages").unwrap();
    assert_eq!(count, 1);
    assert_eq!(event.event, "queue_empty");
    assert_eq!(event.printer_name, "All printers");
    assert!(!next.take_queue(&[]));
    assert!(next.take_batch("messages").is_none());
}

#[tokio::test]
async fn test_command_requires_confirmation_and_records_result() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut server = mock(vec![StatusCode::OK]).await;
    let mut config = settings().config;
    config.address = server.address.to_string();
    assert!(
        cli::test_confirmed(std::slice::from_ref(&config), None, root.path(), "no")
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), server.received.recv())
            .await
            .is_err()
    );
    assert!(cli::test_confirmed(
        std::slice::from_ref(&config),
        Some("slack"),
        root.path(),
        "yes"
    )
    .await
    .is_err());
    cli::test_confirmed(
        std::slice::from_ref(&config),
        Some("webhook"),
        root.path(),
        "yes",
    )
    .await
    .unwrap();
    let request = captured(&mut server).await;
    assert!(String::from_utf8_lossy(&request.body).contains("TEST:"));
    assert_eq!(
        io::read(
            &root.path().join(format!("{}.result", config.state_file())),
            64,
            true
        )
        .await
        .unwrap(),
        b"sent"
    );
}

#[tokio::test]
async fn phone_messages_read_large_filament_history_with_statistics() {
    let _io = TEST_IO.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut ended = record();
    ended.statistics.material = Some("PLA".into());
    ended.statistics.slicer = Some("prusaslicer".into());
    ended.estimate = Some(crate::backend::Estimate {
        spools: (0..16)
            .map(|slot| crate::spools::Usage {
                spool: format!("{slot:032x}"),
                slot,
                required_tenths: Some(100),
                note: Some("a".repeat(200)),
            })
            .collect(),
        ..Default::default()
    });
    let mut bytes = serde_json::to_vec(&ended).unwrap();
    bytes.push(b'\n');
    assert!(bytes.len() > 3072 && bytes.len() < history::MAX_LINE);
    std::fs::write(root.path().join("history.jsonl"), bytes).unwrap();
    let records = read_history(root.path()).await.unwrap();
    assert_eq!(records.len(), 1);
    let first = records.first().unwrap();
    assert_eq!(first.statistics.material.as_deref(), Some("PLA"));
    assert_eq!(first.estimate.as_ref().unwrap().spools.len(), 16);
    let mut oversized = serde_json::to_vec(&ended).unwrap();
    oversized.resize(history::MAX_LINE, b' ');
    oversized.push(b'\n');
    std::fs::write(root.path().join("history.jsonl"), oversized).unwrap();
    assert!(read_history(root.path()).await.is_err());
}
