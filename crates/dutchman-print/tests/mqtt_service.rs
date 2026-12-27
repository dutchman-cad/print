//! The real service uses only simulated printers and a local, deliberately broken broker.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

#[test]
fn mqtt_broker_failures_do_not_delay_stop_cancel_or_service_shutdown() {
    for mode in ["silent", "partial", "close", "absent"] {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new("python3")
            .args(["-I", "-c", include_str!("helpers/mqtt_service.py")])
            .arg(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg(mode)
            .arg(root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn camera_mqtt_and_phone_failures_leave_stop_cancel_and_shutdown_available() {
    let root = tempfile::tempdir().unwrap();
    let output = std::process::Command::new("python3")
        .args(["-I", "-c", include_str!("helpers/mqtt_service.py")])
        .arg(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("combined")
        .arg(root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
