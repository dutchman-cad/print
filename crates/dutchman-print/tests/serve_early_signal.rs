//! A signal sent as soon as the service announces itself still shuts it down cleanly.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead as _, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const SIMULATED: &str =
    "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\n";
// Monitored printers share the other serve path. Nothing listens on this port.
const MONITORED: &str = "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='elegoo-sdcp'\nhost='127.0.0.1'\nport=9\nprofile='resin'\n";

// The gap between the announcement and the first wait for a signal is short, so one
// attempt can miss it. Repeating makes a missing early listener likely to fail.
fn exits_cleanly(config: &str, signal: &str) {
    for attempt in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, config).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut child = Service(
            Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&path)
                .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
                .arg(dir.path().join("data"))
                .env("DUTCHMAN_PRINT_USER", "test")
                .env("DUTCHMAN_PRINT_PASSWORD", "synthetic-password")
                .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut stderr = std::io::BufReader::new(child.0.stderr.take().unwrap());
        let mut line = String::new();
        while !line.starts_with("dutchman-print: listening on http://") {
            line.clear();
            assert_ne!(
                stderr.read_line(&mut line).unwrap(),
                0,
                "ended before listening"
            );
        }
        assert!(Command::new("kill")
            .args([signal, &child.0.id().to_string()])
            .status()
            .unwrap()
            .success());
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "{signal} {attempt}: still running"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut rest = String::new();
        stderr.read_to_string(&mut rest).unwrap();
        assert!(status.success(), "{signal} {attempt}: {status}: {rest}");
    }
}

#[test]
fn simulated_service_accepts_an_immediate_terminate() {
    exits_cleanly(SIMULATED, "-TERM");
}

#[test]
fn simulated_service_accepts_an_immediate_interrupt() {
    exits_cleanly(SIMULATED, "-INT");
}

#[test]
fn printer_service_accepts_an_immediate_terminate() {
    exits_cleanly(MONITORED, "-TERM");
}

#[test]
fn printer_service_accepts_an_immediate_interrupt() {
    exits_cleanly(MONITORED, "-INT");
}
