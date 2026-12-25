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
        snapshot.printers.push(printer);
    }
    let cfg = config(1883);
    let first = messages(&cfg, &snapshot);
    assert_eq!(first.len(), 5 + 64 * (1 + FIELDS.len()));
    assert_eq!(first, messages(&cfg, &snapshot));
    snapshot.printers.pop();
    let next = messages(&cfg, &snapshot);
    assert_eq!(
        first.keys().filter(|t| !next.contains_key(*t)).count(),
        1 + FIELDS.len()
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
    assert!(load_manifest(Some(path), "test_farm").is_empty());
    assert_eq!(messages(&config(1883), &Snapshot::default()).len(), 5);
}

#[tokio::test]
async fn disconnected_broker_reconnects_after_a_wait() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tx = start(config(listener.local_addr().unwrap().port()));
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
}
