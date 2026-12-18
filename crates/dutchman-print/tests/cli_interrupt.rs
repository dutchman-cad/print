//! Interrupt only the CLI PID; all HTTP peers and slicers are synthetic.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

fn interrupt(case: &str) {
    for signal in [2, 15] {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new("python3")
            .args(["-I", "-c", include_str!("helpers/interrupt_cli.py")])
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
fn interrupt_preparation_then_run_next_command() {
    interrupt("prepare");
}

#[test]
fn interrupt_confirmation_then_run_next_command() {
    interrupt("prompt");
}

#[test]
fn interrupt_slow_status_then_run_next_command() {
    interrupt("status");
}

#[test]
fn interrupt_queue_then_run_next_command() {
    interrupt("queue");
}

#[test]
fn interrupt_after_preparation_exits_130() {
    interrupt("prepared-prompt");
}
