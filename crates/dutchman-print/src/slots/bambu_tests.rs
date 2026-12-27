//! Compiled inside the Bambu module: real report normalization, no connections.
use super::*;
#[test]
fn received_report_adds_slots_and_stale_status_hides_them() {
    let mut telemetry = Telemetry::default();
    assert!(telemetry.report(br#"{"print":{"gcode_state":"IDLE","print_error":0,"ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_type":"PLA","tray_color":"FF0000FF","remain":30}]}],"tray_now":"0"},"vt_tray":{"id":"254","tray_type":"PETG"}}}"#));
    let config = crate::config::Printer::default();
    let report = telemetry.printer(&config, FRESH);
    assert_eq!(report.slots.len(), 2);
    assert_eq!(report.slots[0].material.as_deref(), Some("PLA"));
    assert_eq!(report.slots[0].remaining_percent, Some(30));
    assert_eq!(report.slots[1].slot, 254);
    let saved = crate::slots::snapshot(report.slots).unwrap();
    assert!(telemetry.report(
        br#"{"print":{"ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_color":"000000FF"}]}]}}}"#
    ));
    assert!(crate::slots::check_snapshot(&saved, telemetry.printer(&config, FRESH).slots).is_err());
    let changed = telemetry.printer(&config, FRESH).slots;
    assert_eq!(changed[0].color.as_deref(), Some("#000000FF"));
    assert_eq!(changed[0].material.as_deref(), Some("PLA"));
    assert!(telemetry.printer(&config, Duration::ZERO).slots.is_empty());
    telemetry.connected = false;
    assert!(telemetry.printer(&config, FRESH).slots.is_empty());
}
