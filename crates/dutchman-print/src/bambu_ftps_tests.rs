#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::*;
use crate::config::Printer as PrinterConfig;
use crate::safety::hash;
#[path = "../tests/helpers/ftps.rs"]
mod fixture;
use fixture::Fake;
use std::sync::atomic::Ordering;
async fn stage(config: &crate::config::Printer) -> Result<(), Error> {
    tokio::time::timeout(
        Duration::from_secs(30),
        upload(config, "test.gcode.3mf", b"prepared bytes"),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn upload_reuses_tls12_and_tls13_control_session_and_checks_size() {
    for tls12 in [true, false] {
        let fake = Fake::new(tls12, false, 0).await;
        stage(&fake.config).await.unwrap();
        assert_eq!(fake.credentials.load(Ordering::SeqCst), 1);
        assert_eq!(fake.received.load(Ordering::SeqCst), 14);
        assert_eq!(fake.resumed.load(Ordering::SeqCst), 1);
        let fake = Fake::new(tls12, true, 0).await;
        assert!(stage(&fake.config)
            .await
            .unwrap_err()
            .to_string()
            .contains("size differs"));
        assert_eq!(fake.deleted.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn rejects_changed_control_identity_before_credentials() {
    let mut fake = Fake::new(false, false, 0).await;
    fake.config.cert_sha256 = Some("0".repeat(64));
    assert!(stage(&fake.config)
        .await
        .unwrap_err()
        .to_string()
        .contains("TLS identity"));
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rejected_credentials_are_reported_without_echoing_secrets() {
    let mut fake = Fake::new(false, false, 0).await;
    let rejected = format!("synthetic-{}", std::process::id());
    fake.config.access_code = Some(rejected.clone());
    let error = stage(&fake.config).await.unwrap_err();
    assert!(matches!(error, Error::Authentication));
    assert!(!error.to_string().contains(&rejected));
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn data_channel_must_verify_and_resume_before_file_bytes() {
    let fake = Fake::new(false, false, 1).await;
    assert!(stage(&fake.config)
        .await
        .unwrap_err()
        .to_string()
        .contains("data TLS"));
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
    assert_eq!(fake.resumed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn ca_uses_serial_name_for_both_channels() {
    let temp = tempfile::tempdir().unwrap();
    let ca = temp.path().join("synthetic-ca.pem");
    for serial in ["TESTSERIAL", "OTHER-SERIAL"] {
        let mut fake = Fake::new(false, false, 0).await;
        std::fs::write(&ca, &fake.pem).unwrap();
        fake.config.cert_sha256 = None;
        fake.config.ca_file = Some(ca.clone());
        fake.config.serial = Some(serial.into());
        let result = stage(&fake.config).await;
        assert_eq!(result.is_ok(), serial == "TESTSERIAL");
        assert_eq!(
            fake.credentials.load(Ordering::SeqCst),
            usize::from(serial == "TESTSERIAL")
        );
    }
}

#[tokio::test]
async fn trusted_data_channel_without_resumption_receives_no_bytes() {
    for tls12 in [true, false] {
        let fake = Fake::new(tls12, false, 2).await;
        assert!(stage(&fake.config)
            .await
            .unwrap_err()
            .to_string()
            .contains("did not resume"));
        assert_eq!(fake.received.load(Ordering::SeqCst), 0);
        assert_eq!(fake.resumed.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn rejects_filename_injection_and_empty_bytes_before_connecting() {
    let config = crate::config::Printer::default();
    for name in [
        "../test.gcode.3mf",
        "test\r\nQUIT.gcode.3mf",
        "test.3mf",
        "/test.gcode.3mf",
    ] {
        assert!(matches!(
            upload(&config, name, b"x").await,
            Err(Error::Refused(_))
        ));
    }
    assert!(matches!(
        upload(&config, "test.gcode.3mf", b"").await,
        Err(Error::Refused(_))
    ));
    assert!(passive_port("227 (127,0,0,1,0,0)").is_err());
    assert!(passive_port("227 (127,0,0,1,1,256)").is_err());
}

#[tokio::test]
async fn slow_progress_succeeds_and_missing_completion_deletes_file() {
    // At least 1,024 reads by the server with 5 ms after each, so more than five seconds.
    const SIZE: usize = 64 << 20;
    let fake = Fake::new(false, false, 4).await;
    // Longer than a busy computer pauses, and shorter than the whole upload.
    let idle = Duration::from_millis(3500);
    let began = std::time::Instant::now();
    let result = upload_with_idle(
        &fake.config,
        "test.gcode.3mf",
        &vec![1; SIZE],
        idle,
        Duration::from_millis(7000),
    )
    .await;
    assert!(began.elapsed() > idle, "{:?}", began.elapsed());
    assert!(
        result.is_ok(),
        "{result:?}; received {} bytes",
        fake.received.load(Ordering::SeqCst)
    );
    assert_eq!(fake.received.load(Ordering::SeqCst), SIZE);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
    let fake = Fake::new(false, false, 3).await;
    assert!(upload_with_idle(
        &fake.config,
        "test.gcode.3mf",
        b"test",
        Duration::from_millis(200),
        Duration::from_millis(400),
    )
    .await
    .is_err());
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 1);
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, Error>, expected: &str) {
    match result.unwrap_err() {
        Error::Refused(message) => assert_eq!(message, expected),
        error => panic!("Unexpected error: {error:?}"),
    }
}

#[test]
fn reply_parser_and_passive_address_edge_cases() {
    for bytes in [
        b"".as_slice(),
        b"22",
        b"220?bad",
        b"abc reply",
        &[255, 255, 255, b' '],
    ] {
        assert!(matches!(
            parse_reply_line(bytes, &mut None),
            Err(Error::Unavailable)
        ));
    }
    let mut first = None;
    assert_eq!(
        parse_reply_line(b"220-start\r\n", &mut first).unwrap(),
        None
    );
    assert_eq!(
        parse_reply_line(b"230 unrelated\r\n", &mut first).unwrap(),
        None
    );
    assert_eq!(
        parse_reply_line(b"220 done\r\n", &mut first).unwrap(),
        Some((220, "220 done".into()))
    );
    for text in [
        "227 missing",
        "227 (1,2,3,4,5,6",
        "227 (1,2,3)",
        "227 (1,2,3,4,x,1)",
    ] {
        assert!(matches!(passive_port(text), Err(Error::Unavailable)));
    }
    assert_eq!(passive_port("227 (192, 0, 2, 1, 255, 255)").unwrap(), 65535);
    for code in [530, 532] {
        assert!(matches!(
            accepted(code, &[code]),
            Err(Error::Authentication)
        ));
    }
    assert_refused(accepted(550, &[250]), "Printer refused the FTPS operation. Check storage, LAN control permission, and printer compatibility.");
}

#[tokio::test]
async fn bounded_greetings_fail_before_credentials_and_multiline_succeeds() {
    for (mode, message) in [
        (
            5,
            "Cannot read the FTPS reply. Check printer compatibility.",
        ),
        (
            6,
            "Cannot read the FTPS reply. Check printer compatibility.",
        ),
        (7, "FTPS reply is too long. Check printer compatibility."),
    ] {
        let fake = Fake::new(false, false, mode).await;
        assert_refused(stage(&fake.config).await, message);
        assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
        assert_eq!(fake.received.load(Ordering::SeqCst), 0);
    }
    let fake = Fake::new(false, false, 8).await;
    assert!(matches!(stage(&fake.config).await, Err(Error::Unavailable)));
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    for mode in [9, 10] {
        let fake = Fake::new(false, false, mode).await;
        stage(&fake.config).await.unwrap();
        delete(&fake.config, "test.gcode.3mf").await.unwrap();
        assert_eq!(fake.received.load(Ordering::SeqCst), 14);
        assert_eq!(fake.deleted.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn cleanup_failure_is_explicit_and_missing_access_stops_before_data() {
    let fake = Fake::new(false, true, 11).await;
    assert_refused(stage(&fake.config).await, "FTPS upload failed and cleanup is not confirmed. Inspect storage and remove the staged file before preparing again. No print was started.");
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 1);
    let mut fake = Fake::new(false, false, 0).await;
    fake.config.access_code = None;
    assert!(matches!(
        stage(&fake.config).await,
        Err(Error::Authentication)
    ));
    assert!(matches!(
        delete(&fake.config, "test.gcode.3mf").await,
        Err(Error::Authentication)
    ));
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cleanup_rejects_invalid_names_without_sending_a_request() {
    let fake = Fake::new(false, false, 0).await;
    for name in [
        String::new(),
        "x".repeat(129),
        "a.3mf".into(),
        "a..gcode.3mf".into(),
        "a/evil.gcode.3mf".into(),
    ] {
        assert_refused(
            delete(&fake.config, &name).await,
            "Use the staged .gcode.3mf basename for cleanup.",
        );
        assert_refused(
            upload(&fake.config, &name, b"x").await,
            "Use a sliced .gcode.3mf basename and at most 200 MiB of prepared bytes.",
        );
    }
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
    let config = PrinterConfig::default();
    assert!(matches!(
        delete(&config, "test.gcode.3mf").await,
        Err(Error::Unavailable)
    ));
    assert!(matches!(stage(&config).await, Err(Error::Unavailable)));
}

#[tokio::test]
async fn invalid_identity_and_closed_ports_stop_before_credentials() {
    let mut fake = Fake::new(false, false, 0).await;
    fake.config.serial = Some("invalid serial name".into());
    assert!(matches!(stage(&fake.config).await, Err(Error::Unavailable)));
    assert!(matches!(
        delete(&fake.config, "test.gcode.3mf").await,
        Err(Error::Unavailable)
    ));
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    fake.config.serial = Some("TESTSERIAL".into());
    let closed = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    fake.config.ftps_port = Some(closed.local_addr().unwrap().port());
    drop(closed);
    assert!(matches!(stage(&fake.config).await, Err(Error::Unavailable)));
    assert!(matches!(
        delete(&fake.config, "test.gcode.3mf").await,
        Err(Error::Unavailable)
    ));
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn passive_connection_and_storage_refusal_send_no_file_bytes() {
    let fake = Fake::new(false, false, 12).await;
    assert!(matches!(stage(&fake.config).await, Err(Error::Unavailable)));
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
    let fake = Fake::new(false, false, 13).await;
    assert_refused(stage(&fake.config).await,
        "Printer refused the FTPS operation. Check storage, LAN control permission, and printer compatibility.");
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cleanup_tls_failure_is_unavailable_before_credentials() {
    let mut fake = Fake::new(false, false, 0).await;
    fake.config.cert_sha256 = Some("0".repeat(64));
    assert!(matches!(
        delete(&fake.config, "test.gcode.3mf").await,
        Err(Error::Unavailable)
    ));
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn truncated_tls_greeting_and_cleanup_authentication_fail_closed() {
    let fake = Fake::new(false, false, 14).await;
    assert!(matches!(stage(&fake.config).await, Err(Error::Unavailable)));
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    let mut fake = Fake::new(false, false, 0).await;
    fake.config.access_code = Some(format!("synthetic-{}", std::process::id()));
    assert!(matches!(
        delete(&fake.config, "test.gcode.3mf").await,
        Err(Error::Authentication)
    ));
    assert_eq!(fake.deleted.load(Ordering::SeqCst), 0);
    assert_eq!(fake.received.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn silent_and_partial_tls_peers_bound_ftps_without_reconnecting() {
    use std::sync::{atomic::AtomicUsize, Arc};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Each case owns its loopback server and pauses only after the TLS peer stalls.
    let case = |partial| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let observed = connections.clone();
        let stalled = Arc::new(tokio::sync::Notify::new());
        let reached = stalled.clone();
        let server = tokio::spawn(async move {
            let mut peers = tokio::task::JoinSet::new();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                observed.fetch_add(1, Ordering::SeqCst);
                let reached = reached.clone();
                peers.spawn(async move {
                    let mut buf = [0; 4096];
                    assert!(socket.read(&mut buf).await.unwrap() > 0);
                    if partial {
                        socket
                            .write_all(&[0x16, 0x03, 0x03, 0, 32, 2])
                            .await
                            .unwrap();
                    }
                    reached.notify_one();
                    while socket.read(&mut buf).await.unwrap_or(0) > 0 {}
                });
            }
        });
        let config = PrinterConfig {
            host: Some("127.0.0.1".into()),
            ftps_port: Some(port),
            serial: Some("TESTSERIAL".into()),
            access_code: Some("synthetic".into()),
            cert_sha256: Some("0".repeat(64)),
            ..Default::default()
        };
        let started = tokio::time::Instant::now();
        let request = tokio::time::timeout(
            Duration::from_secs(if cfg!(windows) { 12 } else { 8 }),
            upload_with_idle(
                &config,
                "test.gcode.3mf",
                b"synthetic",
                Duration::from_secs(4),
                Duration::from_secs(4),
            ),
        );
        tokio::pin!(request);
        tokio::select! {
            _ = stalled.notified() => {}
            _ = &mut request => panic!("Upload completed before the TLS peer stalled"),
        }
        tokio::time::pause();
        let result = request.await.unwrap();
        tokio::time::resume();
        assert_eq!(
            result.unwrap_err().to_string(),
            "FTPS upload stopped making progress. No print was started."
        );
        assert!(started.elapsed() >= Duration::from_secs(4));
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        server.abort();
        let _ = server.await;
    };
    // Separate runtimes are unnecessary: each case resumes time before returning.
    case(false).await;
    case(true).await;
}
