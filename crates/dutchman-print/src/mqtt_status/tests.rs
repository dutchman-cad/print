use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
fn config(port: u16) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port,
        tls: false,
        ca_file: None,
        user: None,
        password: None,
        password_file: None,
        topic_prefix: "test_farm".into(),
        discovery: true,
    }
}
async fn packet(stream: &mut tokio::net::TcpStream) -> (u8, Vec<u8>) {
    let header = stream.read_u8().await.unwrap();
    let mut size = 0usize;
    let mut multiplier = 1;
    for _ in 0..4 {
        let byte = stream.read_u8().await.unwrap();
        size += usize::from(byte & 127) * multiplier;
        if byte & 128 == 0 {
            break;
        }
        multiplier *= 128;
    }
    assert!(size <= 65536);
    let mut body = vec![0; size];
    stream.read_exact(&mut body).await.unwrap();
    (header, body)
}
#[tokio::test]
async fn check_publishes_then_removes_retained_value_without_subscribing() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = config(listener.local_addr().unwrap().port());
    let broker = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (header, _) = packet(&mut stream).await;
        assert_eq!(header, 0x10);
        stream.write_all(&[0x20, 2, 0, 0]).await.unwrap();
        for payload in [b"test".as_slice(), b"".as_slice()] {
            let (header, body) = packet(&mut stream).await;
            assert_eq!(header, 0x33); // Retained QoS 1 PUBLISH, never SUBSCRIBE.
            let length = usize::from(u16::from_be_bytes([body[0], body[1]]));
            assert_eq!(&body[2..2 + length], b"test_farm/check");
            assert_eq!(&body[4 + length..], payload);
            stream
                .write_all(&[0x40, 2, body[2 + length], body[3 + length]])
                .await
                .unwrap();
        }
        // A broker leaves the connection open; the check ends it.
        let _ = stream.read_u8().await;
    });
    check(cfg).await.unwrap();
    broker.await.unwrap();
}
#[tokio::test]
async fn inbound_publish_has_no_effect_and_never_gets_a_subscription() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = config(listener.local_addr().unwrap().port());
    let tx = start(cfg.clone());
    let original = Snapshot::default();
    tx.send_replace(original.clone());
    let broker = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_eq!(packet(&mut stream).await.0, 0x10);
        stream
            .write_all(&[
                0x20, 2, 0, 0, 0x30, 8, 0, 1, b'x', b's', b't', b'a', b'r', b't',
            ])
            .await
            .unwrap();
        let mut topics = Vec::new();
        for _ in 0..5 {
            let (header, body) = packet(&mut stream).await;
            assert_eq!(header >> 4, 3);
            let length = usize::from(u16::from_be_bytes([body[0], body[1]]));
            topics.push(String::from_utf8(body[2..2 + length].to_vec()).unwrap());
            stream
                .write_all(&[0x40, 2, body[2 + length], body[3 + length]])
                .await
                .unwrap();
        }
        assert!(topics.iter().all(|t| !t.contains("command")));
        assert!(tx.borrow().printers.is_empty());
        assert_eq!(tx.borrow().queue_length, 0);
    };
    tokio::time::timeout(Duration::from_secs(5), broker)
        .await
        .unwrap();
    assert_eq!(messages(&cfg, &original).len(), 5);
}
#[test]
fn bounded_config_and_unknown_fields() {
    assert!(config(1883).validate().is_ok());
    let mut cfg = config(1883);
    cfg.topic_prefix = "bad/#".into();
    assert!(cfg.validate().is_err());
    let cfg: Config = toml::from_str("host = 'localhost'\nfuture_field = 1").unwrap();
    assert!(cfg.validate().is_ok());
}
#[tokio::test]
async fn refused_login_returns_a_private_actionable_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = config(listener.local_addr().unwrap().port());
    let broker = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        packet(&mut stream).await;
        stream.write_all(&[0x20, 2, 0, 5]).await.unwrap();
    });
    let error = check(cfg).await.unwrap_err();
    assert!(error.contains("credentials"));
    assert!(!error.contains("127.0.0.1"));
    broker.await.unwrap();
}
#[test]
fn sixty_four_printers_have_stable_discovery_and_removal_topics() {
    let mut snapshot = Snapshot::default();
    for n in 0..64 {
        let printer = serde_json::from_value(json!({"id": format!("printer-{n}"), "name": "Synthetic", "model": "Test", "state": "idle", "controls": [], "job_id": null, "job_name": null, "progress": null, "seconds_left": null, "nozzle_temperature": null, "bed_temperature": null})).unwrap();
        snapshot.printers.push(Reading::new(printer));
    }
    let cfg = config(1883);
    let first = messages(&cfg, &snapshot);
    assert_eq!(first.len(), 5 + 64 * (2 + FIELDS.len()));
    assert_eq!(first, messages(&cfg, &snapshot));
    snapshot.printers.pop();
    let next = messages(&cfg, &snapshot);
    assert_eq!(
        first.keys().filter(|t| !next.contains_key(*t)).count(),
        2 + FIELDS.len()
    );
}
#[tokio::test]
async fn silent_broker_cannot_backpressure_latest_value_slot() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tx = start(config(listener.local_addr().unwrap().port()));
    for n in 0..1000 {
        tx.send_replace(Snapshot {
            queue_length: n,
            ..Default::default()
        });
    }
    assert_eq!(tx.borrow().queue_length, 999);
    drop(tx);
}
#[test]
fn damaged_manifest_does_not_block_telemetry() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mqtt-discovery.json");
    std::fs::write(&path, b"{broken").unwrap();
    let (topics, writable) = load_manifest(Some(path.clone()), "test_farm");
    assert!(topics.is_empty());
    assert!(writable);
    save_manifest(
        Some(path.clone()),
        vec!["homeassistant/sensor/test_farm_state/config".into()],
    );
    assert_eq!(
        std::fs::read(path.with_extension("damaged-0.json")).unwrap(),
        b"{broken"
    );
    assert_ne!(std::fs::read(&path).unwrap(), b"{broken");
    assert_eq!(messages(&config(1883), &Snapshot::default()).len(), 5);
}

#[tokio::test]
async fn disconnected_broker_reconnects_after_a_wait() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let manifest = directory.path().join("mqtt-discovery.json");
    std::fs::write(&manifest, b"{broken").unwrap();
    let tx = start_saved(
        config(listener.local_addr().unwrap().port()),
        Some(manifest.clone()),
    );
    tx.send_replace(Snapshot::default());
    let broker = async {
        let (mut first, _) = listener.accept().await.unwrap();
        assert_eq!(packet(&mut first).await.0, 0x10);
        first.write_all(&[0x20, 2, 0, 5]).await.unwrap();
        drop(first);
        let began = tokio::time::Instant::now();
        let (mut second, _) = listener.accept().await.unwrap();
        assert!(began.elapsed() >= Duration::from_millis(900));
        assert_eq!(packet(&mut second).await.0, 0x10);
    };
    tokio::time::timeout(Duration::from_secs(8), broker)
        .await
        .unwrap();
    drop(tx);
    // Recovery is done once per publisher, rather than once per connection attempt.
    assert!(manifest.with_extension("damaged-0.json").exists());
    assert!(!manifest.with_extension("damaged-1.json").exists());
}

fn printer(id: &str, state: &str) -> crate::backend::Printer {
    serde_json::from_value(json!({"id": id, "name": "Test", "model": "Test", "state": state, "controls": [], "job_name": "part.gcode", "seconds_left": 120})).unwrap()
}
#[tokio::test(start_paused = true)]
async fn last_good_read_and_estimate_stay_fixed_until_printer_recovers() {
    let readings = Readings::default();
    let cfg = config(1883);
    readings.observe(&printer("one", "printing"));
    readings.observe(&printer("two", "offline"));
    let snapshot = || Snapshot {
        printers: readings.snapshot(),
        ..Default::default()
    };
    let first = messages(&cfg, &snapshot());
    let status = "test_farm/printer/6f6e65/status";
    let availability = "test_farm/printer/6f6e65/availability";
    let never_read: Value =
        serde_json::from_str(&first["test_farm/printer/74776f/status"]).unwrap();
    assert!(never_read.get("last_read_at").is_none());
    assert_eq!(first["test_farm/printer/74776f/availability"], "offline");
    let report: Value = serde_json::from_str(&first[status]).unwrap();
    assert!(report["last_read_at"].as_str().is_some());
    tokio::time::advance(Duration::from_secs(59)).await;
    readings.observe(&printer("one", "offline"));
    let before = messages(&cfg, &snapshot());
    assert_eq!(before[availability], "online");
    assert_eq!(before[status], first[status]);
    // Another printer stays fresh independently.
    readings.observe(&printer("two", "idle"));
    tokio::time::advance(Duration::from_secs(1)).await;
    let stale = messages(&cfg, &snapshot());
    assert_eq!(stale[availability], "offline");
    assert_eq!(stale["test_farm/printer/74776f/availability"], "online");
    assert_eq!(stale[status], first[status]);
    let discovery: Value =
        serde_json::from_str(&stale["homeassistant/sensor/test_farm_6f6e65_progress/config"])
            .unwrap();
    assert_eq!(discovery["availability_mode"], "all");
    assert_eq!(
        discovery["availability"][0]["topic"],
        "test_farm/availability"
    );
    assert_eq!(discovery["availability"][1]["topic"], availability);
    readings.observe(&printer("one", "printing"));
    assert_eq!(messages(&cfg, &snapshot())[availability], "online");
}

#[tokio::test]
async fn publisher_exits_promptly_for_each_broker_failure() {
    for mode in ["silent", "partial", "close", "absent", "no_ack"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = config(listener.local_addr().unwrap().port());
        let (tx, task) = spawn(cfg, None);
        tx.send_replace(Snapshot::default());
        if mode == "absent" {
            drop(listener);
            tokio::time::sleep(Duration::from_millis(30)).await;
        } else {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap();
            packet(&mut stream).await;
            match mode {
                "partial" => stream.write_all(&[0x20, 2, 0]).await.unwrap(),
                "close" => {
                    drop(stream);
                    drop(tx);
                    tokio::time::timeout(Duration::from_secs(1), task)
                        .await
                        .unwrap()
                        .unwrap();
                    continue;
                }
                "no_ack" => {
                    stream.write_all(&[0x20, 2, 0, 0]).await.unwrap();
                    // The worker is now waiting for a QoS 1 acknowledgement.
                    tokio::time::timeout(Duration::from_secs(4), packet(&mut stream))
                        .await
                        .unwrap();
                }
                _ => {}
            }
            drop(tx);
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            continue;
        }
        drop(tx);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }
}

#[test]
fn manifest_backup_never_overwrites_an_earlier_damaged_copy() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mqtt-discovery.json");
    std::fs::write(path.with_extension("damaged-0.json"), b"older damage").unwrap();
    std::fs::write(&path, b"new damage").unwrap();
    assert!(load_manifest(Some(path.clone()), "test_farm").1);
    assert_eq!(
        std::fs::read(path.with_extension("damaged-0.json")).unwrap(),
        b"older damage"
    );
    assert_eq!(
        std::fs::read(path.with_extension("damaged-1.json")).unwrap(),
        b"new damage"
    );
}

#[test]
fn mqtt_reconnect_marks_retained_printers_offline_before_their_first_read() {
    let cfg = config(1883);
    let previous = BTreeMap::from([(
        "homeassistant/sensor/test_farm_6f6e65_state/config".into(),
        String::new(),
    )]);
    let current = current_messages(&cfg, &Snapshot::default(), &previous);
    assert_eq!(current["test_farm/printer/6f6e65/availability"], "offline");
    // Keep it offline on later publications too, without restoring retired sensors.
    let next = current_messages(&cfg, &Snapshot::default(), &current);
    assert_eq!(next, current);
    assert!(!next.contains_key("homeassistant/sensor/test_farm_6f6e65_state/config"));
}

#[test]
fn mqtt_keeps_the_original_manifest_when_all_backup_names_are_taken() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mqtt-discovery.json");
    std::fs::write(&path, b"damage").unwrap();
    for n in 0..100 {
        std::fs::write(
            path.with_extension(format!("damaged-{n}.json")),
            b"older damage",
        )
        .unwrap();
    }
    let (topics, writable) = load_manifest(Some(path.clone()), "test_farm");
    assert!(topics.is_empty());
    assert!(!writable);
    assert_eq!(std::fs::read(&path).unwrap(), b"damage");
    assert_eq!(
        std::fs::read(path.with_extension("damaged-99.json")).unwrap(),
        b"older damage"
    );
}

#[tokio::test]
async fn mqtt_notification_observations_never_claim_shared_bed_clearance() {
    let readings = Readings::default();
    let mut report = printer("one", "idle");
    report.needs_clearing = Some(false);
    readings.observe_raw(&report);
    let snapshot = Snapshot {
        printers: readings.snapshot(),
        ..Default::default()
    };
    let current = messages(&config(1883), &snapshot);
    let status: Value = serde_json::from_str(&current["test_farm/printer/6f6e65/status"]).unwrap();
    assert!(status["needs_clearing"].is_null());
    assert_eq!(current["test_farm/printer/6f6e65/availability"], "online");
}
