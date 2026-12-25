#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::*;
use serde_json::json;
use std::sync::atomic::Ordering;
#[path = "../tests/helpers/bambu.rs"]
pub(crate) mod fake;
use fake::Fake;
fn config(fake: &Fake) -> crate::config::Printer {
    crate::config::Printer {
        kind: Some("bambu".into()),
        host: Some("127.0.0.1".into()),
        port: Some(fake.port),
        serial: Some("TESTSERIAL".into()),
        access_code: Some("test-access".into()),
        cert_sha256: Some(crate::safety::hash(fake.cert.as_ref())),
        id: "bambu".into(),
        name: "Bambu".into(),
        model: "Test model".into(),
        ..Default::default()
    }
}
fn client(fake: &Fake, oneshot: bool) -> Client {
    let mut c = Client::new(config(fake), oneshot).unwrap();
    c.fresh = Duration::from_millis(180);
    c.pacing = Duration::from_millis(200);
    c
}
async fn state(c: &Client, expected: PrinterState, detail: &str) -> Printer {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let p = c.snapshot().await;
            if p.state == expected && p.detail.as_deref() == Some(detail) {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
// Pause and Resume need the printer to have reported its job on this connection. Yield
// rather than sleep so tests with a spinning clock task still make progress.
async fn report_job(fake: &Fake, c: &Client) {
    fake.reports
        .send(json!({"print":{"gcode_state":"RUNNING","gcode_start_time":123,"subtask_name":"Test cube"}}))
        .unwrap();
    for _ in 0..100_000 {
        if c.snapshot().await.state == PrinterState::Printing {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the fake printer's running report never arrived");
}
// Observe the merged report rather than guessing when the MQTT worker runs.
async fn bed_temperature(c: &Client, expected: f64) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if c.snapshot().await.bed_temperature == Some(expected) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn full_state_deltas_states_missing_values_and_stale() {
    let fake = Fake::new().await;
    let c = client(&fake, false);
    let p = c.snapshot().await;
    assert_eq!(p.state, PrinterState::Idle);
    assert_eq!(p.seconds_left, Some(180));
    assert_eq!(p.progress, Some(0.2));
    assert_eq!(p.nozzle_temperature, Some(210.0));
    for (wire, mapped) in [
        ("PREPARE", PrinterState::Printing),
        ("RUNNING", PrinterState::Printing),
        ("PAUSE", PrinterState::Paused),
        ("FINISH", PrinterState::Idle),
        ("FAILED", PrinterState::Idle),
        ("NEW_STATE", PrinterState::Error),
        ("IDLE", PrinterState::Idle),
    ] {
        fake.reports
            .send(json!({"print":{"gcode_state":wire}}))
            .unwrap();
        let p = state(&c, mapped, wire).await;
        assert_eq!(p.job_name.as_deref(), Some("Test cube"));
        assert_eq!(p.bed_temperature, Some(55.0));
        if wire == "FINISH" || wire == "FAILED" {
            assert_eq!(p.needs_clearing, Some(true));
        }
    }
    fake.reports
        .send(json!({"print":{"bed_temper":60,"mc_remaining_time":null,"mc_percent":null}}))
        .unwrap();
    bed_temperature(&c, 60.0).await;
    let p = c.snapshot().await;
    assert_eq!(p.bed_temperature, Some(60.0));
    assert_eq!(p.seconds_left, None);
    assert_eq!(p.progress, None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(c.snapshot().await.state, PrinterState::Offline);
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    assert_eq!(fake.requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn upload_refuses_unknown_errors_busy_unknown_and_stale_status() {
    let fake = Fake::new().await;
    let mut c = client(&fake, false);
    c.config.lan_control = true;
    c.snapshot().await;
    // The fixture's first report omits print_error, so readiness is unknown.
    assert!(c
        .upload("test.gcode.3mf", b"x", 1)
        .await
        .unwrap_err()
        .to_string()
        .contains("readiness"));
    for wire in ["RUNNING", "PAUSE", "NEW_STATE"] {
        fake.reports
            .send(json!({"print":{"gcode_state":wire,"print_error":0}}))
            .unwrap();
        let expected = match wire {
            "RUNNING" => PrinterState::Printing,
            "PAUSE" => PrinterState::Paused,
            "FINISH" => PrinterState::Idle,
            _ => PrinterState::Error,
        };
        state(&c, expected, wire).await;
        assert!(c
            .upload("test.gcode.3mf", b"x", 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("readiness"));
    }
    fake.reports
        .send(json!({"print":{"gcode_state":"IDLE","print_error":42}}))
        .unwrap();
    state(&c, PrinterState::Error, "IDLE").await;
    assert!(c
        .upload("test.gcode.3mf", b"x", 1)
        .await
        .unwrap_err()
        .to_string()
        .contains("readiness"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(c
        .upload("test.gcode.3mf", b"x", 1)
        .await
        .unwrap_err()
        .to_string()
        .contains("readiness"));
    fake.reports
        .send(json!({"print":{"gcode_state":"IDLE","print_error":0}}))
        .unwrap();
    state(&c, PrinterState::Idle, "IDLE").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    // A live delta refreshes the merged state even when machine state and errors do not repeat.
    fake.reports
        .send(json!({"print":{"bed_temper":61}}))
        .unwrap();
    bed_temperature(&c, 61.0).await;
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    assert!(c.ready().await.is_ok());
}
#[tokio::test]
async fn reconnect_merges_deltas_while_full_request_is_paced() {
    let fake = Fake::new().await;
    let mut c = client(&fake, false);
    c.pacing = Duration::from_millis(1500);
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    fake.reports
        .send(json!({"print":{"gcode_state":"PAUSE","bed_temper":99}}))
        .unwrap();
    state(&c, PrinterState::Paused, "PAUSE").await;
    fake.reports.send(Value::Null).unwrap();
    Fake::wait(&fake.connections, 2).await;
    assert_eq!(fake.requests.load(Ordering::SeqCst), 1);
    fake.reports
        .send(json!({"print":{"mc_percent":42}}))
        .unwrap();
    let p = state(&c, PrinterState::Paused, "PAUSE").await;
    // A new connection keeps the job's state but not old telemetry such as the bed
    // temperature; deltas from the new connection merge in at once.
    assert_eq!(p.bed_temperature, None);
    assert_eq!(p.progress, Some(0.42));
    assert_eq!(fake.requests.load(Ordering::SeqCst), 1);
    Fake::wait(&fake.requests, 2).await;
    state(&c, PrinterState::Paused, "PAUSE").await;
}
#[tokio::test]
async fn authentication_and_tls_identity_fail_before_credentials() {
    let fake = Fake::new().await;
    let mut p = config(&fake);
    p.access_code = Some("wrong-secret".into());
    let c = Client::new(p, true).unwrap();
    let p = c.snapshot().await;
    assert_eq!(p.state, PrinterState::Offline);
    assert!(p.detail.unwrap().contains("authentication"));
    for pin in [
        "0".repeat(64),
        crate::safety::hash(
            rcgen::generate_simple_self_signed(vec!["TESTSERIAL".into()])
                .unwrap()
                .cert
                .der(),
        ),
    ] {
        let mut p = config(&fake);
        p.cert_sha256 = Some(pin);
        let c = Client::new(p, true).unwrap();
        assert_eq!(c.snapshot().await.state, PrinterState::Offline);
    }
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn ca_serial_validation_and_one_shot_disconnect() {
    let fake = Fake::new().await;
    let temp = tempfile::tempdir().unwrap();
    let ca = temp.path().join("ca.pem");
    std::fs::write(&ca, fake.pem.replace("\n", "\r\n")).unwrap();
    let mut p = config(&fake);
    p.cert_sha256 = None;
    p.ca_file = Some(ca);
    let c = Client::new(p.clone(), true).unwrap();
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    Fake::wait(&fake.disconnects, 1).await;
    p.serial = Some("OTHER-SERIAL".into());
    let c = Client::new(p, true).unwrap();
    assert_eq!(c.snapshot().await.state, PrinterState::Offline);
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 1);
}
#[test]
fn bounds_and_contradictory_reports() {
    for (fields, expected) in [
        (json!({"gcode_state":""}), PrinterState::Error),
        (json!({"gcode_state":"unknown"}), PrinterState::Error),
        (json!({"gcode_state":42}), PrinterState::Offline),
        (json!({}), PrinterState::Offline),
    ] {
        let mut telemetry = Telemetry::default();
        telemetry.report(&serde_json::to_vec(&json!({"print":fields})).unwrap());
        assert_eq!(
            telemetry
                .printer(&crate::config::Printer::default(), FRESH)
                .state,
            expected
        );
    }
    let p = crate::config::Printer::default();
    let mut s = Telemetry::default();
    assert!(!s.report(br#"{"print":{"bed_temper":30}}"#));
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Offline);
    assert!(s.report(br#"{"print":{"gcode_state":"IDLE","print_error":123,"mc_remaining_time":18446744073709551615,"mc_percent":101}}"#));
    let report = s.printer(&p, FRESH);
    assert_eq!(report.state, PrinterState::Error);
    assert_eq!(report.seconds_left, None);
    assert_eq!(report.progress, None);
    assert!(s.report(br#"{"print":{"command":"ack"}}"#));
    assert!(s.report(br#"{"print":{"subtask_name":null,"gcode_file":"fallback.gcode","nozzle_temper":-5,"mc_percent":-1}}"#));
    let report = s.printer(&p, FRESH);
    assert_eq!(report.job_name.as_deref(), Some("fallback.gcode"));
    assert_eq!(report.nozzle_temperature, Some(-5.0));
    assert_eq!(report.progress, None);
    assert!(s.report(br#"{"print":{"gcode_state":"FINISH"}}"#));
    assert!(s.terminal);
    s.terminal = false;
    assert!(s.report(br#"{"print":{"bed_temper":31}}"#));
    assert!(!s.terminal);
    assert!(s.report(br#"{"print":{"gcode_state":"IDLE"}}"#));
    assert!(s.report(br#"{"print":{"gcode_state":"FINISH"}}"#));
    assert!(s.terminal);
}

#[tokio::test]
async fn keepalive_timeout_reconnects_without_old_state() {
    let fake = Fake::new().await;
    let mut c = client(&fake, false);
    c.options.set_keep_alive(Duration::from_secs(1));
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    fake.reports.send(json!({"test_ignore_ping":true})).unwrap();
    Fake::wait(&fake.connections, 2).await;
    Fake::wait(&fake.requests, 2).await;
    state(&c, PrinterState::Idle, "IDLE").await;
}

#[tokio::test]
async fn secrets_are_redacted_from_telemetry() {
    let fake = Fake::new().await;
    let c = client(&fake, false);
    c.snapshot().await;
    fake.reports
        .send(json!({"print":{"gcode_state":"test-access","subtask_name":"test-access"}}))
        .unwrap();
    let p = state(&c, PrinterState::Error, "[redacted]").await;
    assert_eq!(p.job_name.as_deref(), Some("[redacted]"));
}

#[tokio::test]
async fn configuration_requires_explicit_trust_and_private_credentials() {
    let fake = Fake::new().await;
    let good = config(&fake);
    assert!(validate(&good).is_ok());
    assert_eq!(
        Client::new(good.clone(), true)
            .unwrap()
            .options
            .broker_address()
            .1,
        fake.port
    );
    let mut p = good.clone();
    p.port = None;
    assert_eq!(
        Client::new(p, true).unwrap().options.broker_address().1,
        8883
    );
    let mut p = good.clone();
    p.port = Some(0);
    assert!(validate(&p).is_err());
    let mut p = good.clone();
    p.ftps_port = Some(0);
    assert!(validate(&p).is_err());
    for port in ["-1", "65536", "'8883'"] {
        let text = format!("id='test'\nname='Test'\nmodel='Synthetic'\nport={port}\n");
        assert!(toml::from_str::<crate::config::Printer>(&text).is_err());
    }

    let mut p = good.clone();
    p.cert_sha256 = None;
    assert!(validate(&p).is_err());
    p = good.clone();
    p.ca_file = Some("ca.pem".into());
    assert!(validate(&p).is_err());
    p = good.clone();
    p.cert_sha256 = Some("bad".into());
    assert!(validate(&p).is_err());
    p = good.clone();
    p.serial = Some("topic/#".into());
    assert!(validate(&p).is_err());
    p = good.clone();
    p.host = Some("http://127.0.0.1".into());
    assert!(validate(&p).is_err());
    p = good.clone();
    p.access_code = None;
    assert!(validate(&p).is_err());
    p = good;
    p.api_key = Some("unused".into());
    assert!(validate(&p).is_err());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn idle_deltas_keep_merged_readiness_online() {
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let mut c = client(&fake, false);
    c.config.lan_control = true;
    c.snapshot().await;
    for temperature in 30..36 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        fake.reports
            .send(json!({"print":{"bed_temper":temperature}}))
            .unwrap();
        bed_temperature(&c, f64::from(temperature)).await;
        assert_eq!(c.snapshot().await.state, PrinterState::Idle);
        c.ready().await.unwrap();
    }
    assert_eq!(fake.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn oversized_or_malformed_hms_blocks_and_cannot_grow_cache() {
    let mut s = Telemetry::default();
    s.report(&serde_json::to_vec(&json!({"print":{"gcode_state":"IDLE","print_error":0,"hms":vec![json!({"attr":1024,"code":1});65]}})).unwrap());
    assert!(s.serious_hms());
    assert!(!s.fields.contains_key("hms"));
    s.report(br#"{"print":{"hms":[{"attr":"invalid","code":1}]}}"#);
    assert!(s.serious_hms());
    s.report(br#"{"print":{"hms":[]}}"#);
    assert!(!s.serious_hms());
}

#[tokio::test]
async fn control_enabled_one_shot_keeps_monitoring_until_drop() {
    let fake = Fake::new().await;
    let mut config = config(&fake);
    config.lan_control = true;
    let c = Client::new(config, true).unwrap();
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    fake.reports
        .send(json!({"print":{"gcode_state":"PAUSE"}}))
        .unwrap();
    state(&c, PrinterState::Paused, "PAUSE").await;
    assert_eq!(fake.disconnects.load(Ordering::SeqCst), 0);
}

#[test]
fn hms_severity_ignores_adjacent_attribute_flags() {
    let mut s = Telemetry::default();
    s.report(br#"{"print":{"gcode_state":"IDLE","print_error":0,"hms":[{"attr":50336768,"code":65543}]}}"#);
    // 0x03001400: informational severity, with a separate higher attribute flag.
    assert!(!s.serious_hms());
    s.report(br#"{"print":{"hms":[{"attr":50336000,"code":262151}]}}"#);
    // 0x03001100: fatal severity despite the code's high word being 4.
    assert!(s.serious_hms());
}

#[test]
fn explicit_ams_removal_clears_cached_material() {
    let mut s = Telemetry::default();
    let full = br#"{"print":{"gcode_state":"IDLE","ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_type":"PLA"}]}]}}}"#;
    for removed in [
        br#"{"print":{"ams":{"ams":[]}}}"#.as_slice(),
        br#"{"print":{"ams":{"ams":[{"id":"0","tray":[]}]}}}"#.as_slice(),
    ] {
        s.report(full);
        assert_eq!(s.fields.get("tray_0").and_then(Value::as_str), Some("PLA"));
        s.report(removed);
        assert!(!s.fields.contains_key("tray_0"));
    }
}

#[test]
fn historical_error_stays_historical_until_its_value_changes() {
    let p = crate::config::Printer::default();
    let mut s = Telemetry::default();
    s.report(br#"{"print":{"gcode_state":"FAILED","print_error":42}}"#);
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Idle);
    s.report(br#"{"print":{"gcode_state":"PREPARE","print_error":42}}"#);
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Printing);
    s.report(br#"{"print":{"print_error":43}}"#);
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Error);
    s.report(br#"{"print":{"print_error":0}}"#);
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Printing);
    s.report(br#"{"print":{"print_error":42}}"#);
    assert_eq!(s.printer(&p, FRESH).state, PrinterState::Error);
}

#[tokio::test]
async fn commands_share_monitor_and_require_their_own_sequence_reply() {
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let mut config = config(&fake);
    config.lan_control = true;
    let c = Arc::new(Client::new(config, false).unwrap());
    c.snapshot().await;
    fake.reports.send(json!({"print":{"gcode_state":"RUNNING","gcode_start_time":123,"subtask_name":"external"}})).unwrap();
    state(&c, PrinterState::Printing, "RUNNING").await;
    fake.wrong_sequence.store(true, Ordering::SeqCst);
    let command = tokio::spawn({
        let c = c.clone();
        async move {
            c.command(
                json!({"print":{"command":"pause","param":""}}),
                "external",
                "PAUSE",
                Some("external:123"),
                &mut None,
            )
            .await
        }
    });
    state(&c, PrinterState::Paused, "PAUSE").await;
    assert!(!command.is_finished());
    let sequence = fake.commands.lock().await[0]["print"]["sequence_id"].clone();
    fake.reports
        .send(json!({"print":{"sequence_id":sequence,"result":"SUCCESS"}}))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), command)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    assert_eq!(fake.commands.lock().await.len(), 1);
}

#[tokio::test]
async fn stages_and_dual_nozzle_deltas_are_bounded_and_visible() {
    let fake = Fake::new().await;
    let c = Client::new(config(&fake), false).unwrap();
    c.snapshot().await;
    for (stage, label) in [
        (1, "Bed leveling"),
        (7, "Heating nozzle"),
        (13, "Homing"),
        (987, "Stage 987"),
    ] {
        fake.reports.send(json!({"print":{"gcode_state":"PREPARE","stg_cur":stage,"device":{"extruder":{"info":[{"id":0,"temp":(220 << 16) | 201},{"id":1,"temp":(230 << 16) | 205}]}}}})).unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let p = c.snapshot().await;
                if p.detail.as_deref().is_some_and(|d| d.contains(label)) {
                    assert_eq!(p.nozzle_temperature, Some(201.0));
                    assert!(p.detail.unwrap().contains("Nozzle 1: 205"));
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

#[test]
fn synthetic_mapping_priority_and_freshness() {
    let config = crate::config::Printer::default();
    let fresh = Duration::from_secs(60);
    for (wire, expected) in [
        ("IDLE", PrinterState::Idle),
        ("FINISH", PrinterState::Idle),
        ("FAILED", PrinterState::Idle),
        ("PREPARE", PrinterState::Printing),
        ("RUNNING", PrinterState::Printing),
        ("PAUSE", PrinterState::Paused),
        ("unknown", PrinterState::Error),
    ] {
        let mut telemetry = Telemetry {
            connected: true,
            received: Some(Instant::now()),
            ..Default::default()
        };
        telemetry.fields.insert("gcode_state".into(), json!(wire));
        assert_eq!(telemetry.printer(&config, fresh).state, expected);
        telemetry.fields.insert("print_error".into(), json!(42));
        assert_eq!(telemetry.printer(&config, fresh).state, PrinterState::Error);
        telemetry.fields.insert("print_error".into(), json!(0));
        telemetry
            .fields
            .insert("hms".into(), json!([{"attr":0,"code":1}]));
        assert_eq!(
            telemetry.printer(&config, fresh).state,
            if wire == "PAUSE" {
                PrinterState::Attention
            } else {
                PrinterState::Error
            }
        );
        telemetry.connected = false;
        assert_eq!(
            telemetry.printer(&config, fresh).state,
            PrinterState::Offline
        );
        telemetry.connected = true;
        assert_eq!(
            telemetry.printer(&config, Duration::ZERO).state,
            PrinterState::Offline
        );
    }
    assert_eq!(
        Telemetry::default().printer(&config, fresh).state,
        PrinterState::Offline
    );
}

#[test]
fn listed_telemetry_deltas_clear_obsolete_values() {
    let mut t = Telemetry::default();
    assert!(!t.report(b"{"));
    assert!(!t.report(b"{}"));
    assert!(t.report(br#"{"print":{"gcode_state":"RUNNING","hms":false}}"#));
    assert!(t.serious_hms());
    assert_eq!(t.hms_detail(), "HMS status is invalid. Read fresh status");
    for frame in [
        json!({"ams":{"ams":[{"id":0,"tray":[{"id":0,"tray_type":"PLA"}]}]}}),
        json!({"ams":{"ams":[{"id":0,"tray":[{"id":0}]}]}}),
    ] {
        assert!(t.report(&serde_json::to_vec(&json!({"print":frame})).unwrap()));
    }
    assert_eq!(t.fields.get("tray_0"), Some(&Value::Null));
    assert!(t.report(br#"{"print":{"ams":{"ams":[{"id":0,"tray":[]}]}}}"#));
    assert!(!t.fields.contains_key("tray_0"));
    assert!(t.report(br#"{"print":{"vt_tray":{"tray_type":"PLA"}}}"#));
    assert!(t.report(br#"{"print":{"vt_tray":{}}}"#));
    assert_eq!(t.fields.get("external_tray"), Some(&Value::Null));
    assert!(t.report(
        br#"{"print":{"device":{"extruder":{"info":[{"id":0,"temp":200},{"id":1,"temp":210}]}}}}"#
    ));
    assert_eq!(t.fields.get("nozzle_temperature_0"), Some(&json!(200)));
    assert!(t.report(br#"{"print":{"device":{"extruder":{"info":[{"id":0,"temp":null}]}}}}"#));
    assert!(!t.fields.contains_key("nozzle_temperature_0"));
    assert!(t.report(br#"{"print":{"device":{"extruder":{}},"bed_temper":[]}}"#));
    assert!(!t.fields.contains_key("nozzle_temperature_1"));
    assert!(!t.fields.contains_key("bed_temper"));
}
#[test]
fn listed_stage_labels_and_fuzz_frames() {
    let mut t = Telemetry::default();
    for (stage, label) in [
        (2, "Heating bed"),
        (3, "XY vibration calibration"),
        (4, "Changing filament"),
        (5, "G-code pause"),
        (6, "Filament runout"),
        (8, "Extrusion calibration"),
        (9, "Scanning bed"),
        (10, "First layer inspection"),
        (11, "Identifying plate"),
        (12, "Lidar calibration"),
        (18, "Lidar calibration"),
        (14, "Cleaning nozzle"),
        (15, "Checking temperatures"),
        (16, "User pause"),
        (17, "Front cover open"),
        (19, "Flow calibration"),
        (20, "Nozzle temperature fault"),
        (21, "Bed temperature fault"),
    ] {
        assert!(t.report(
            &serde_json::to_vec(&json!({"print":{"gcode_state":"RUNNING","stg_cur":stage}}))
                .unwrap()
        ));
        assert_eq!(
            t.printer(&crate::config::Printer::default(), Duration::from_secs(30))
                .detail,
            Some(format!("RUNNING; {label}"))
        );
    }
    // Exercise the public newline framing adapter with the same accepted/rejected reports.
    fuzz_parse(b"{}\n{\n{\"print\":{\"gcode_state\":\"IDLE\"}}");
    assert!(t.connected);
}
#[test]
fn listed_ca_file_failures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ca.pem");
    let mut p = crate::config::Printer {
        ca_file: Some(path.clone()),
        ..Default::default()
    };
    assert_eq!(tls(&p).unwrap_err(), "Cannot open Bambu ca_file.");
    std::fs::write(&path, vec![b' '; (1 << 20) + 1]).unwrap();
    assert_eq!(tls(&p).unwrap_err(), "Bambu ca_file exceeds 1 MiB.");
    std::fs::write(&path, b"").unwrap();
    assert_eq!(
        tls(&p).unwrap_err(),
        "Add a PEM CA certificate to Bambu ca_file."
    );
    std::fs::write(
        &path,
        b"-----BEGIN CERTIFICATE-----
AA==
-----END CERTIFICATE-----
",
    )
    .unwrap();
    assert_eq!(tls(&p).unwrap_err(), "Cannot trust Bambu CA certificate.");
    p.ca_file = None;
    p.serial = Some("invalid serial name".into());
    assert_eq!(
        tls(&p).unwrap_err(),
        "Check the Bambu serial certificate name."
    );
    p.ca_file = Some(dir.path().to_owned());
    assert!(tls(&p).is_err());
}

#[test]
fn every_documented_stage_has_specific_detail() {
    let labels = [
        (1, "Bed leveling"),
        (2, "Heating bed"),
        (3, "XY vibration calibration"),
        (4, "Changing filament"),
        (5, "G-code pause"),
        (6, "Filament runout"),
        (7, "Heating nozzle"),
        (8, "Extrusion calibration"),
        (9, "Scanning bed"),
        (10, "First layer inspection"),
        (11, "Identifying plate"),
        (12, "Lidar calibration"),
        (13, "Homing"),
        (14, "Cleaning nozzle"),
        (15, "Checking temperatures"),
        (16, "User pause"),
        (17, "Front cover open"),
        (18, "Lidar calibration"),
        (19, "Flow calibration"),
        (20, "Nozzle temperature fault"),
        (21, "Bed temperature fault"),
        (99, "Stage 99"),
    ];
    for (stage, label) in labels {
        let mut t = Telemetry::default();
        assert!(t.report(
            &serde_json::to_vec(&json!({"print":{"gcode_state":"RUNNING","stg_cur":stage}}))
                .unwrap()
        ));
        let p = t.printer(&Default::default(), Duration::from_secs(60));
        assert_eq!(p.state, PrinterState::Printing);
        assert_eq!(p.detail, Some(format!("RUNNING; {label}")));
    }
}

#[test]
fn malformed_deltas_invalidate_only_bounded_cached_fields() {
    let mut t = Telemetry::default();
    for input in [b"invalid".as_slice(), b"{}", b"{\"print\":[]}"] {
        assert!(!t.report(input));
        assert!(t.fields.is_empty());
        assert!(!t.connected);
    }
    let report = |t: &mut Telemetry, value: Value| {
        assert!(t.report(&serde_json::to_vec(&json!({"print":value})).unwrap()));
    };
    report(
        &mut t,
        json!({"gcode_state":"IDLE","subtask_name":"old","gcode_start_time":42,
        "nozzle_temper":210,"device":{"extruder":{"info":[{"id":0,"temp":220},{"id":1,"temp":230}]}},
        "ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_type":"PLA"}]}]}}),
    );
    report(
        &mut t,
        json!({"subtask_name":"new","device":{"extruder":{"info":[{"id":0,"temp":null},{"id":1,"temp":4294967296u64}]}},
        "ams":{"ams":[{"id":0,"tray":[]}]}}),
    );
    for key in [
        "gcode_start_time",
        "nozzle_temper",
        "nozzle_temperature_0",
        "nozzle_temperature_1",
        "tray_0",
    ] {
        assert!(!t.fields.contains_key(key), "{key}");
    }
    report(
        &mut t,
        json!({"device":{"extruder":{"info":null}},"vt_tray":{"tray_type":"x".repeat(129)}}),
    );
    assert_eq!(t.fields.get("external_tray"), Some(&Value::Null));
    report(
        &mut t,
        json!({"mc_percent":101,"mc_remaining_time":u64::MAX,"bed_temper":{"unexpected":1},"hms":[{"attr":0}]}),
    );
    let p = t.printer(&Default::default(), Duration::from_secs(60));
    assert_eq!(p.state, PrinterState::Error);
    assert_eq!(p.progress, None);
    assert_eq!(p.seconds_left, None);
    assert_eq!(p.bed_temperature, None);
    assert_eq!(
        p.detail.as_deref(),
        Some("IDLE; HMS status is invalid. Read fresh status")
    );
    report(&mut t, json!({"hms":[]}));
    assert_eq!(
        t.printer(&Default::default(), Duration::from_secs(60))
            .state,
        PrinterState::Idle
    );
}

#[test]
fn partial_tray_and_extruder_deltas_keep_cached_values() {
    let mut s = Telemetry::default();
    assert!(s.report(br#"{"print":{"gcode_state":"IDLE","ams":{"ams":[{"id":"0","tray":[{"id":"1","tray_type":"PLA"}]}]},"vt_tray":{"tray_type":"PETG"},"device":{"extruder":{"info":[{"id":0,"temp":200}]}}}}"#));
    let before = s.fields.clone();
    // Deltas without a material, a tray list, or a known nozzle change nothing.
    assert!(s.report(br#"{"print":{"ams":{"ams":[{"id":"0","tray":[{"id":"1","remain":50}]},{"id":"1"}]},"vt_tray":{"id":"254","remain":1},"nozzle_temper":1,"device":{"extruder":{"info":[{"id":5,"temp":300}]}}}}"#));
    for key in ["tray_1", "external_tray", "nozzle_temperature_0"] {
        assert_eq!(s.fields.get(key), before.get(key), "{key}");
    }
    assert_eq!(s.fields["tray_1"], "PLA");
    assert!(!s.fields.contains_key("nozzle_temperature_5"));
    // An impossible slot or a unit without an id makes the cached slots untrustworthy.
    assert!(s.report(br#"{"print":{"ams":{"ams":[{"id":"0","tray":[{"id":"9","tray_type":"ABS"}]},{"tray":[{"id":"1","tray_type":"ABS"}]}]}}}"#));
    assert!(!s.fields.keys().any(|key| key.starts_with("tray_")));
    assert_eq!(s.fields["external_tray"], "PETG");
}

fn control_client(fake: &Fake) -> Client {
    let mut config = config(fake);
    config.lan_control = true;
    Client::new(config, false).unwrap()
}

#[tokio::test]
async fn unbuildable_and_closed_commands_send_nothing() {
    let fake = Fake::new().await;
    let c = control_client(&fake);
    for payload in [json!({}), json!({"print":1})] {
        assert_eq!(
            match c.command(payload, "job", "PAUSE", None, &mut None).await {
                Err(Error::NotSent(message)) => message,
                other => panic!("Expected not sent, got {other:?}"),
            },
            "Cannot build the Bambu command. Review the start profile."
        );
    }
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    c.snapshot().await;
    c.shutdown().await;
    assert!(matches!(
        c.command(
            json!({"print":{"command":"pause"}}),
            "job",
            "PAUSE",
            None,
            &mut None
        )
        .await,
        Err(Error::Unavailable)
    ));
    assert!(fake.commands.lock().await.is_empty());
}

#[tokio::test]
async fn oversized_command_fails_itself_and_the_queued_command() {
    let fake = Fake::new().await;
    let c = control_client(&fake);
    c.snapshot().await;
    report_job(&fake, &c).await;
    let send = |param: String| {
        let c = &c;
        async move {
            c.command(
                json!({"print":{"command":"pause","param":param}}),
                "job",
                "PAUSE",
                None,
                &mut None,
            )
            .await
        }
    };
    // The first exceeds the 4096 byte packet limit, closing the connection while the second waits.
    let (first, second) = tokio::join!(send("x".repeat(5000)), send(String::new()));
    // Neither command is written: the oversized packet is refused before writing and the
    // queued one is dropped with the connection. Which of them sees the closed connection
    // first depends on scheduling, so either may report "not sent" or "unavailable".
    for result in [&first, &second] {
        assert!(
            matches!(result, Err(Error::NotSent(_) | Error::Unavailable)),
            "{result:?}"
        );
    }
    assert!(fake.commands.lock().await.is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn a_matching_reply_without_a_result_does_not_confirm() {
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    fake.wrong_sequence.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    fake.reports.send(json!({"print":{"gcode_state":"RUNNING","gcode_start_time":123,"subtask_name":"external"}})).unwrap();
    state(&c, PrinterState::Printing, "RUNNING").await;
    let command = tokio::spawn({
        let c = c.clone();
        async move {
            c.command(
                json!({"print":{"command":"pause","param":""}}),
                "external",
                "PAUSE",
                Some("external:123"),
                &mut None,
            )
            .await
        }
    });
    state(&c, PrinterState::Paused, "PAUSE").await;
    let sequence = fake.commands.lock().await[0]["print"]["sequence_id"].clone();
    fake.reports
        .send(json!({"print":{"sequence_id":sequence,"gcode_state":"PAUSE","subtask_name":"external","print_error":0,"bed_temper":77}}))
        .unwrap();
    bed_temperature(&c, 77.0).await;
    assert!(!command.is_finished());
    fake.reports
        .send(json!({"print":{"sequence_id":sequence,"result":"SUCCESS","gcode_state":"PAUSE","subtask_name":"external"}}))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), command)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    c.shutdown().await;
}

#[tokio::test]
async fn a_report_without_machine_state_takes_the_printer_offline() {
    let fake = Fake::new().await;
    let c = Client::new(config(&fake), false).unwrap();
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    fake.reports
        .send(json!({"print":{"gcode_state":null}}))
        .unwrap();
    let p = state(
        &c,
        PrinterState::Offline,
        "Bambu telemetry is stale. Wait for fresh reports.",
    )
    .await;
    assert_eq!(p.job_name, None);
    c.shutdown().await;
}

#[tokio::test]
async fn one_shot_disconnects_after_a_second_buffered_report() {
    let fake = Fake::new().await;
    fake.repeat_report.store(true, Ordering::SeqCst);
    let c = Client::new(config(&fake), true).unwrap();
    assert_eq!(c.snapshot().await.state, PrinterState::Idle);
    Fake::wait(&fake.disconnects, 1).await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn shutdown_during_the_first_snapshot_never_connects() {
    let fake = Fake::new().await;
    let c = Client::new(config(&fake), true).unwrap();
    // The single threaded runtime polls shutdown before the new monitor first runs.
    let (printer, ()) = tokio::join!(c.snapshot(), c.shutdown());
    assert_eq!(printer.state, PrinterState::Offline);
    // Count sign-ins, not bare connections: a client from another test can still be
    // retrying a port this fake was just given, but it cannot pass this fake's TLS.
    assert_eq!(fake.credentials.load(Ordering::SeqCst), 0);
    assert!(c.worker.lock().await.is_none());
}

/// Accepts connections and keeps them open without ever answering.
async fn silent() -> (u16, tokio::task::JoinHandle<()>, Arc<tokio::sync::Notify>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(tokio::sync::Notify::new());
    let signal = accepted.clone();
    let task = tokio::spawn(async move {
        let mut sockets = Vec::new();
        loop {
            sockets.push(listener.accept().await.unwrap());
            signal.notify_one();
        }
    });
    (port, task, accepted)
}

#[tokio::test]
async fn shutdown_interrupts_a_stalled_handshake() {
    let fake = Fake::new().await;
    let (port, server, accepted) = silent().await;
    let mut config = config(&fake);
    config.port = Some(port);
    let c = Arc::new(Client::new(config, false).unwrap());
    let snapshot = tokio::spawn({
        let c = c.clone();
        async move { c.snapshot().await }
    });
    tokio::time::timeout(Duration::from_secs(30), accepted.notified())
        .await
        .unwrap();
    let begin = std::time::Instant::now();
    c.shutdown().await;
    assert!(begin.elapsed() < Duration::from_secs(10));
    assert!(c.worker.lock().await.is_none());
    assert_eq!(snapshot.await.unwrap().state, PrinterState::Offline);
    server.abort();
}

#[tokio::test]
async fn shutdown_aborts_a_monitor_that_does_not_stop() {
    let fake = Fake::new().await;
    let c = Client::new(config(&fake), false).unwrap();
    let alive = Arc::new(());
    let held = alive.clone();
    *c.worker.lock().await = Some(tokio::spawn(async move {
        let _held = held;
        std::future::pending::<()>().await;
    }));
    // No socket work remains: only the monitor shutdown deadline must elapse.
    tokio::time::pause();
    c.shutdown().await;
    assert_eq!(Arc::strong_count(&alive), 1);
    assert!(c.worker.lock().await.is_none());
}

#[tokio::test]
async fn delete_gives_up_on_a_silent_printer() {
    let fake = Fake::new().await;
    let (port, server, accepted) = silent().await;
    let mut config = config(&fake);
    config.ftps_port = Some(port);
    let c = Client::new(config, false).unwrap();
    let begin = tokio::time::Instant::now();
    let request = c.delete("job.gcode.3mf");
    tokio::pin!(request);
    tokio::select! {
        _ = accepted.notified() => {}
        _ = &mut request => panic!("Delete completed before the peer stalled"),
    }
    // The peer retains its socket; only the TLS deadline can make progress.
    tokio::time::pause();
    assert!(matches!(request.await, Err(Error::Unavailable)));
    assert!(begin.elapsed() >= Duration::from_secs(15));
    server.abort();
}

#[tokio::test]
async fn fingerprint_refuses_an_unusable_serial_and_unreadable_certificate() {
    let fake = Fake::new().await;
    let mut p = config(&fake);
    p.cert_sha256 = None;
    p.serial = Some("-SERIAL".into());
    assert_eq!(
        fingerprint(&p).await.err().unwrap(),
        "Check the Bambu serial certificate name."
    );
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);

    // TLS reads only the key from the certificate; the details report parses its dates.
    let key = rcgen::generate_simple_self_signed(vec!["TESTSERIAL".into()]).unwrap();
    let mut der = key.cert.der().to_vec();
    // Put a letter into the first validity date, a 13-byte UTCTime for 1975. The random serial
    // number comes earlier and can hold the first two bytes, so the year is matched too.
    let date = der
        .windows(4)
        .position(|w| w == [0x17, 0x0d, b'7', b'5'])
        .unwrap();
    der[date + 2] = b'X';
    let server = rustls::ServerConfig::builder_with_provider(crate::tls_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(der)],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    p.port = Some(listener.local_addr().unwrap().port());
    p.serial = Some("TESTSERIAL".into());
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let _stream = tokio_rustls::TlsAcceptor::from(Arc::new(server))
            .accept(socket)
            .await;
        std::future::pending::<()>().await;
    });
    assert_eq!(
        fingerprint(&p).await.err().unwrap(),
        "Cannot read the Bambu certificate details."
    );
    task.abort();
}

#[tokio::test]
async fn consumed_monitor_receiver_returns_cached_status_without_connecting() {
    let fake = Fake::new().await;
    let c = client(&fake, false);
    c.command_rx.lock().await.take();
    let printer = c.snapshot().await;
    assert_eq!(printer.state, PrinterState::Offline);
    assert_eq!(
        printer.detail.as_deref(),
        Some("Waiting for fresh Bambu telemetry.")
    );
    assert!(c.worker.lock().await.is_none());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    assert!(fake.commands.lock().await.is_empty());
}

#[tokio::test]
async fn closed_monitor_exits_before_opening_a_socket() {
    let fake = Fake::new().await;
    let c = client(&fake, false);
    c.closed.send_replace(true);
    monitor(
        c.options.clone(),
        "TESTSERIAL".into(),
        c.state.clone(),
        false,
        c.pacing,
        (
            c.command_rx.lock().await.take().unwrap(),
            c.stop_rx.lock().await.take().unwrap(),
        ),
        (c.reports.clone(), c.closed.subscribe()),
    )
    .await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(
        c.state.borrow().reason,
        "Waiting for fresh Bambu telemetry."
    );
}

#[test]
fn empty_ams_unit_and_invalid_extruder_slot_remove_only_their_cached_material() {
    let mut telemetry = Telemetry::default();
    assert!(telemetry.report(br#"{"print":{"gcode_state":"IDLE","ams":{"ams":[{"id":1,"tray":[{"id":0,"tray_type":"PLA"}]}]},"device":{"extruder":{"info":[{"id":0,"temp":210}]}}}}"#));
    assert_eq!(telemetry.fields.get("tray_4"), Some(&json!("PLA")));
    assert_eq!(
        telemetry.fields.get("nozzle_temperature_0"),
        Some(&json!(210))
    );
    telemetry.report(br#"{"print":{"ams":{"ams":[{"id":1,"tray":[]}]},"device":{"extruder":{"info":[{"id":0,"temp":null}]}}}}"#);
    assert!(!telemetry.fields.contains_key("tray_4"));
    assert!(!telemetry.fields.contains_key("nozzle_temperature_0"));
    assert_eq!(telemetry.fields.get("gcode_state"), Some(&json!("IDLE")));
}

#[test]
fn optional_full_report_fields_preserve_running_state() {
    let config = crate::config::Printer {
        lan_control: true,
        ..Default::default()
    };
    for (wire, field) in [
        ("nozzle_temper", "nozzle_temperature"),
        ("bed_temper", "bed_temperature"),
        ("mc_percent", "progress"),
        ("mc_remaining_time", "seconds_left"),
        ("subtask_name", "job_name"),
    ] {
        for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
            let mut fields = json!({"gcode_state":"RUNNING", "print_error":0,
                "subtask_name":"Synthetic", "gcode_start_time":123,
                "nozzle_temper":210, "bed_temper":60, "mc_percent":25, "mc_remaining_time":3});
            if let Some(value) = replacement {
                fields[wire] = value;
            } else {
                fields.as_object_mut().unwrap().remove(wire);
            }
            let mut telemetry = Telemetry::default();
            assert!(telemetry.report(&serde_json::to_vec(&json!({"print":fields})).unwrap()));
            let printer = telemetry.printer(&config, FRESH);
            assert_eq!(printer.state, PrinterState::Printing);
            assert!(
                serde_json::to_value(&printer).unwrap()[field].is_null(),
                "{wire}"
            );
            if printer.job_id.is_some() {
                assert!(printer.controls.iter().any(|c| c == "stop"));
            }
            let text = crate::text_report(&[printer]);
            if field == "progress" {
                assert!(!text.contains('%'));
            }
            if field == "seconds_left" {
                assert!(!text.contains("s left"));
            }
        }
    }
}

#[tokio::test]
async fn stop_reaches_printer_while_start_reply_is_held() {
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let mut config = config(&fake);
    config.lan_control = true;
    let c = Arc::new(Client::new(config, false).unwrap());
    c.snapshot().await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let start = tokio::spawn({
        let c = c.clone();
        async move {
            c.command(
                json!({"print":{"command":"project_file","subtask_name":"Test cube"}}),
                "Test cube",
                "RUNNING",
                None,
                &mut None,
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(30), fake.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(30),
        c.command(
            json!({"print":{"command":"stop"}}),
            "Test cube",
            "FAILED",
            None,
            &mut None,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!start.is_finished());
    let commands = fake.commands.lock().await;
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[1]["print"]["command"], "stop");
    drop(commands);
    fake.release.notify_waiters();
    // The held Start is deliberately uncertain after Stop. It must never be replayed.
    start.abort();
    let _ = start.await;
    c.shutdown().await;
}

#[tokio::test]
async fn stop_precedes_eight_queued_commands_and_continuous_reports() {
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let mut cfg = config(&fake);
    cfg.lan_control = true;
    let c = Client::new(cfg, false).unwrap();
    let mut receipts = Vec::new();
    for _ in 0..8 {
        let (sent, received) = oneshot::channel();
        c.commands
            .try_send(CommandRequest {
                writing: Default::default(),
                budget: crate::stop_deadline::current(),
                payload: json!({"print":{"command":"pause"}}),
                identity: None,
                name: "Test cube".into(),
                sent,
            })
            .unwrap();
        receipts.push(received);
    }
    let (sent, received) = oneshot::channel();
    c.stops
        .send(CommandRequest {
            writing: Default::default(),
            budget: crate::stop_deadline::current(),
            payload: json!({"print":{"command":"stop","sequence_id":"priority"}}),
            identity: None,
            name: "Test cube".into(),
            sent,
        })
        .await
        .unwrap();
    let flood = tokio::spawn({
        let reports = fake.reports.clone();
        async move {
            loop {
                let _ = reports.send(json!({"print":{"gcode_state":"RUNNING"}}));
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    });
    c.snapshot().await;
    tokio::time::timeout(Duration::from_secs(30), received)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if !fake.commands.lock().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fake.commands.lock().await[0]["print"]["command"], "stop");
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    flood.abort();
    let _ = flood.await;
    c.shutdown().await;
}

#[tokio::test]
async fn stop_interrupts_sixty_second_reconnect_backoff() {
    let fake = Fake::new().await;
    let mut cfg = config(&fake);
    cfg.lan_control = true;
    let c = Client::new(cfg, false).unwrap();
    let mut stops = c.stop_rx.lock().await.take().unwrap();
    let mut closed = c.closed.subscribe();
    let mut pending = None;
    let (sent, received) = oneshot::channel();
    c.stops
        .send(CommandRequest {
            writing: Default::default(),
            budget: crate::stop_deadline::current(),
            payload: json!({"print":{"command":"stop"}}),
            identity: None,
            name: "Test cube".into(),
            sent,
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        reconnect_wait(&mut closed, &mut stops, &mut pending, 60),
    )
    .await
    .unwrap();
    // Put the awakened request back before starting the same monitoring connection.
    c.stops.send(pending.take().unwrap()).await.unwrap();
    *c.stop_rx.lock().await = Some(stops);
    c.snapshot().await;
    tokio::time::timeout(Duration::from_secs(30), received)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while fake.commands.lock().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fake.commands.lock().await.len(), 1);
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    c.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn expired_stop_budget_reaches_mqtt_worker_without_publishing() {
    queued_stop_after_reply(None).await;
}

#[tokio::test(start_paused = true)]
async fn queued_stop_after_refused_dispatch_never_publishes() {
    queued_stop_after_reply(Some(0)).await;
}

#[tokio::test(start_paused = true)]
async fn queued_stop_after_timed_out_dispatch_never_publishes() {
    queued_stop_after_reply(Some(1)).await;
}

#[tokio::test(start_paused = true)]
async fn queued_stop_with_live_budget_publishes_once() {
    queued_stop_after_reply(Some(2)).await;
}

// Keep the receipt open after dispatch returns, so the budget rather than a
// closed receipt must prevent the queued publish on the replacement connection.
async fn queued_stop_after_reply(mode: Option<u8>) {
    queued_control_after_reply(mode, "stop").await;
}

async fn queued_control_after_reply(mode: Option<u8>, action: &str) {
    let mut budget = None;
    if mode.is_none() {
        let result: Result<(), Error> = crate::stop_deadline::run(async {
            budget = crate::stop_deadline::current();
            std::future::pending().await
        })
        .await;
        assert!(matches!(result, Err(Error::NotSent(_))));
    }
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = control_client(&fake);
    let (sent, mut received) = oneshot::channel();
    let writing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let result: Result<(), Error> = crate::stop_deadline::run(async {
        if mode.is_some() {
            budget = crate::stop_deadline::current();
        }
        c.stops
            .send(CommandRequest {
                writing: writing.clone(),
                budget,
                payload: json!({"print":{"command":action}}),
                identity: None,
                name: "Test cube".into(),
                sent,
            })
            .await
            .unwrap();
        if matches!(mode, Some(0 | 1)) {
            if mode == Some(1) {
                tokio::time::timeout(Duration::from_millis(1), std::future::pending::<()>())
                    .await
                    .unwrap_err();
            }
            crate::stop_deadline::dispatched();
            Err(Error::Unavailable)
        } else {
            Ok(())
        }
    })
    .await;
    assert_eq!(result.is_err(), matches!(mode, Some(0 | 1)));
    if mode == Some(3) {
        // Model the caller claiming cancellation while the receipt stays alive.
        assert!(!writing.swap(true, Ordering::SeqCst));
    }
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    // Exercise reconnect retention before starting the actual TLS/MQTT worker.
    let mut stops = c.stop_rx.lock().await.take().unwrap();
    let (_closed_tx, mut closed) = watch::channel(false);
    let mut pending = None;
    reconnect_wait(&mut closed, &mut stops, &mut pending, 60).await;
    stops.close();
    // Put the retained request into a replacement worker queue.
    let (replacement, rx) = mpsc::channel(8);
    replacement.send(pending.take().unwrap()).await.unwrap();
    *c.stop_rx.lock().await = Some(rx);
    c.snapshot().await;
    let mut outcome = None;
    for _ in 0..100_000 {
        match received.try_recv() {
            Ok(result) => {
                outcome = Some(result);
                break;
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => tokio::task::yield_now().await,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) if mode == Some(3) => break,
            Err(error) => panic!("Stop receipt closed: {error}"),
        }
    }
    if mode == Some(2) {
        outcome.unwrap().unwrap();
        for _ in 0..100_000 {
            if !fake.commands.lock().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    } else if mode != Some(3) {
        // Stop reports the deadline; Pause and Resume may first refuse on the live-job check.
        // Either way nothing was sent.
        let error = outcome.unwrap().unwrap_err();
        assert!(matches!(error, Error::NotSent(_)), "{action}: {error:?}");
    }
    c.shutdown().await;
    assert_eq!(
        fake.commands.lock().await.len(),
        usize::from(mode == Some(2))
    );
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn stop_budget_expires_during_bambu_identity_read_without_sending() {
    let fake = Fake::new().await;
    let c = control_client(&fake);
    let held = c.worker.lock().await;
    let result = crate::stop_deadline::run(async {
        let live = c.snapshot().await;
        c.command(
            json!({"print":{"command":"stop"}}),
            "Test cube",
            "FAILED",
            live.job_id.as_deref(),
            &mut None,
        )
        .await
    })
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."
    );
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn stop_sent_just_before_bambu_deadline_keeps_held_reply() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    report_job(&fake, &c).await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::run(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"stop"}}),
                    "Test cube",
                    "FAILED",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    fake.release.notify_waiters();
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    stop.await.unwrap().unwrap();
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

#[tokio::test]
async fn disabled_controls_send_no_request() {
    let fake = Fake::new().await;
    let c = client(&fake, false);
    for action in ["stop", "pause", "resume"] {
        let result = c
            .command(
                json!({"print":{"command":action}}),
                "job",
                "",
                None,
                &mut None,
            )
            .await;
        assert!(matches!(result, Err(Error::NotSent(_))));
    }
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn pause_budget_expires_during_bambu_identity_read_without_sending() {
    let fake = Fake::new().await;
    let c = control_client(&fake);
    let held = c.worker.lock().await;
    let result = crate::stop_deadline::control(async {
        let live = c.snapshot().await;
        c.command(
            json!({"print":{"command":"pause"}}),
            "Test cube",
            "PAUSE",
            live.job_id.as_deref(),
            &mut None,
        )
        .await
    })
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."
    );
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn pause_sent_just_before_bambu_deadline_keeps_held_reply() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    report_job(&fake, &c).await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::control(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"pause"}}),
                    "Test cube",
                    "PAUSE",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    fake.release.notify_waiters();
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    stop.await.unwrap().unwrap();
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn resume_budget_expires_during_bambu_identity_read_without_sending() {
    let fake = Fake::new().await;
    let c = control_client(&fake);
    let held = c.worker.lock().await;
    let result = crate::stop_deadline::control(async {
        let live = c.snapshot().await;
        c.command(
            json!({"print":{"command":"resume"}}),
            "Test cube",
            "RUNNING",
            live.job_id.as_deref(),
            &mut None,
        )
        .await
    })
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."
    );
    assert!(fake.commands.lock().await.is_empty());
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn resume_sent_just_before_bambu_deadline_keeps_held_reply() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    report_job(&fake, &c).await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::control(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"resume"}}),
                    "Test cube",
                    "RUNNING",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    fake.release.notify_waiters();
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    stop.await.unwrap().unwrap();
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

/// Exercise the real MQTT worker, rather than substituting a backend error.
#[tokio::test]
async fn connection_login_and_pre_publish_deadline_leave_controls_not_sent() {
    for fault in ["connection", "login", "deadline"] {
        for action in ["stop", "pause", "resume"] {
            let fake = Fake::new().await;
            match fault {
                "connection" => fake.refuse_connections.store(usize::MAX, Ordering::SeqCst),
                "login" => fake.reject_login.store(true, Ordering::SeqCst),
                _ => fake.hold_login.store(true, Ordering::SeqCst),
            }
            let c = control_client(&fake);
            // None of these faults can publish; exercise the full budget in virtual time.
            // A held login already uses up the four seconds in the first status read.
            let held = fault == "deadline";
            if held {
                tokio::time::pause();
            }
            // The deadline can drop the operation before it pauses, so resume only a paused clock.
            let paused = std::sync::atomic::AtomicBool::new(held);
            let operation = async {
                let live = c.snapshot().await;
                if !held {
                    tokio::time::pause();
                    paused.store(true, Ordering::SeqCst);
                }
                c.command(
                    json!({"print":{"command":action}}),
                    "Test cube",
                    if action == "stop" {
                        "FAILED"
                    } else if action == "pause" {
                        "PAUSE"
                    } else {
                        "RUNNING"
                    },
                    live.job_id.as_deref(),
                    &mut None,
                )
                .await
            };
            let result = tokio::time::timeout(Duration::from_secs(30), async {
                if action == "stop" {
                    crate::stop_deadline::run(operation).await
                } else {
                    crate::stop_deadline::control(operation).await
                }
            })
            .await
            .unwrap();
            assert!(
                matches!(result, Err(Error::NotSent(_))),
                "{fault}/{action}: {result:?}"
            );
            if fault == "deadline" {
                assert_eq!(result.unwrap_err().to_string(),
                    "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.");
            }
            assert!(fake.commands.lock().await.is_empty(), "{fault}/{action}");
            c.shutdown().await;
            if paused.load(Ordering::SeqCst) {
                tokio::time::resume();
            }
        }
    }
}

// No real printer or DNS resolver is used: an invalid name fails locally.
#[tokio::test]
async fn control_connection_failures_are_not_sent_and_status_is_offline() {
    for failure in ["refused", "dns", "tls"] {
        let fake = Fake::new().await;
        let mut cfg = config(&fake);
        cfg.lan_control = true;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        if failure == "refused" {
            cfg.port = Some(listener.local_addr().unwrap().port());
        } else if failure == "tls" {
            cfg.cert_sha256 = Some("00".repeat(32));
        }
        drop(listener);
        let mut c = Client::new(cfg, false).unwrap();
        if failure == "dns" {
            c.options = MqttOptions::new("synthetic-dns", "invalid\0name", 8883);
        }
        assert_eq!(c.snapshot().await.state, PrinterState::Offline);
        // The endpoint is unusable; advance command budgets without wall-clock waits.
        tokio::time::pause();
        for command in ["stop", "pause", "resume"] {
            let result = c
                .command(
                    json!({"print":{"command":command}}),
                    "Test cube",
                    "FAILED",
                    None,
                    &mut None,
                )
                .await;
            assert!(
                matches!(result, Err(Error::NotSent(_))),
                "{failure}: {command}: {result:?}"
            );
        }
        assert!(fake.commands.lock().await.is_empty());
        c.shutdown().await;
        tokio::time::resume();
    }
}

// Nothing may connect, so no socket can race the paused clock, and Tokio does not
// advance it while a DNS lookup is running.
#[tokio::test(start_paused = true)]
async fn reserved_dns_failure_leaves_controls_not_sent_and_status_offline() {
    let fake = Fake::new().await;
    let mut cfg = config(&fake);
    // RFC 6761 reserves .invalid; unlike a NUL-containing name this reaches DNS.
    cfg.host = Some("mqtt-printer.invalid".into());
    cfg.lan_control = true;
    let c = Client::new(cfg, false).unwrap();
    for action in ["stop", "pause", "resume"] {
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            c.command(
                json!({"print":{"command":action}}),
                "Test cube",
                "FAILED",
                None,
                &mut None,
            )
            .await
        })
        .await
        .unwrap();
        let error = result.unwrap_err();
        assert!(matches!(error, Error::NotSent(_)), "{action}: {error:?}");
        let reply = crate::error_reply::CliError::from(error).document();
        assert_eq!(reply["sent"], false, "{action}: {reply}");
        assert_eq!(c.snapshot().await.state, PrinterState::Offline, "{action}");
        assert!(fake.commands.lock().await.is_empty(), "{action}");
        assert_eq!(fake.connections.load(Ordering::SeqCst), 0, "{action}");
    }
    c.shutdown().await;
}

// Leave the receipt alive after expiry: reconnect must consult the budget,
// rather than relying on cancellation of the receiver to suppress the write.
#[tokio::test(start_paused = true)]
async fn all_controls_expired_before_reconnect_publish_nothing() {
    for action in ["stop", "pause", "resume"] {
        queued_control_after_reply(None, action).await;
    }
}

#[tokio::test(start_paused = true)]
async fn stop_sender_claim_before_deadline_has_uncertain_outcome() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::run(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"stop"}}),
                    "Test cube",
                    "FAILED",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    assert!(matches!(stop.await.unwrap(), Err(Error::Refused(_))));
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn pause_sender_claim_before_deadline_has_uncertain_outcome() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    report_job(&fake, &c).await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::control(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"pause"}}),
                    "Test cube",
                    "PAUSE",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    assert!(matches!(stop.await.unwrap(), Err(Error::Refused(_))));
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn resume_sender_claim_before_deadline_has_uncertain_outcome() {
    let clock = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let fake = Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let c = Arc::new(control_client(&fake));
    c.snapshot().await;
    report_job(&fake, &c).await;
    fake.hold_reply.store(true, Ordering::SeqCst);
    let stop = tokio::spawn({
        let c = c.clone();
        async move {
            crate::stop_deadline::control(async {
                tokio::time::sleep(Duration::from_millis(3999)).await;
                c.command(
                    json!({"print":{"command":"resume"}}),
                    "Test cube",
                    "RUNNING",
                    None,
                    &mut None,
                )
                .await
            })
            .await
        }
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(3999)).await;
    fake.entered.notified().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..100_000 {
        if stop.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stop.is_finished());
    assert!(matches!(stop.await.unwrap(), Err(Error::Refused(_))));
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn timeout_claim_with_live_receipt_prevents_all_control_publishes() {
    for action in ["stop", "pause", "resume"] {
        queued_control_after_reply(Some(3), action).await;
    }
}
