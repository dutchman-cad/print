//! Signal the real service during synthetic work, then restart its private store.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

fn interrupt(case: &str) {
    for signal in [2, 15] {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new("python3")
            .args(["-I", "-c", include_str!("helpers/interrupt_serve.py")])
            .arg(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg(case)
            .arg(signal.to_string())
            .arg(root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{case}, signal {signal}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn serve_signals_during_half_upload_preserve_completed_jobs_on_restart() {
    interrupt("upload");
}

#[test]
fn serve_signals_during_slice_reap_slicer_and_preserve_completed_jobs_on_restart() {
    interrupt("slice");
}
