//! `serve --log-file` with the real program and a simulated printer on loopback.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "helpers/recovery_service.rs"]
#[allow(dead_code)]
mod service;

use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const SERIAL: &str = "SYNTHETIC-SERIAL-7";
const LISTENING: &str = "dutchman-print: listening on http://";

struct Running {
    child: Child,
    window: PathBuf,
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(value) = done() {
            return value;
        }
        assert!(began.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The printer's id is also its serial number, so an ordinary message holds a secret.
fn simulated() -> String {
    format!("[backend]\nkind='simulated'\n[[printers]]\nid='{SERIAL}'\nserial='{SERIAL}'\nname='Demo'\nmodel='Synthetic'\nexternal_job='Part'\n")
}

impl Running {
    fn start(root: &Path, config: &str, listen: &str, log: &Path) -> Self {
        let path = root.join("config.toml");
        std::fs::write(&path, config).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let window = root.join("window.txt");
        let child = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(root.join("data"))
            .args(["serve", "--listen", listen, "--log-file"])
            .arg(log)
            .env("DUTCHMAN_PRINT_USER", "test")
            .env("DUTCHMAN_PRINT_PASSWORD", "synthetic-password")
            .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&window).unwrap())
            .spawn()
            .unwrap();
        Self { child, window }
    }
    fn seen(&self) -> String {
        std::fs::read_to_string(&self.window).unwrap()
    }
    fn address(&self) -> String {
        wait("The service did not start", || {
            let seen = self.seen();
            let (_, rest) = seen.split_once(LISTENING)?;
            rest.split_once('\n').map(|(address, _)| address.to_owned())
        })
    }
    fn end(&mut self) -> ExitStatus {
        wait("The service did not end", || self.child.try_wait().unwrap())
    }
    fn terminate(&mut self) {
        let id = self.child.id().to_string();
        let sent = Command::new("kill").args(["-TERM", &id]).status().unwrap();
        assert!(sent.success());
        assert!(self.end().success(), "{}", self.seen());
    }
}

async fn act(address: &str, action: &str) -> (u16, Value) {
    let (code, challenge) = service::request(
        address,
        "POST",
        "/api/v1/confirmations",
        json!({"action": action, "printer": SERIAL}),
    )
    .await;
    assert_eq!(code, 201, "{challenge}");
    service::request(
        address,
        "POST",
        &format!("/api/v1/printers/{SERIAL}/{action}"),
        json!({"confirmation": challenge["id"]}),
    )
    .await
}

fn saved(log: &Path, text: &str) -> String {
    wait(&format!("Not saved: {text}"), || {
        std::fs::read_to_string(log)
            .ok()
            .filter(|saved| saved.contains(text))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_reach_the_window_and_the_file_and_a_restart_appends() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("print.log");
    for restart in 1..=2 {
        let mut running = Running::start(root.path(), &simulated(), "127.0.0.1:0", &log);
        let address = running.address();
        assert_eq!(act(&address, "stop").await.0, 200);
        let (code, cleared) = act(&address, "clear").await;
        assert_eq!(code, 204, "{cleared}");
        running.terminate();
        // Only the file hides the serial number and adds its own time.
        let seen = running.seen();
        assert!(seen.contains(&format!("printer={SERIAL}")), "{seen}");
        let saved = std::fs::read_to_string(&log).unwrap();
        assert!(!saved.contains(SERIAL), "{saved}");
        assert_eq!(saved.matches(" action=stop").count(), restart, "{saved}");
        let last: Vec<_> = saved.lines().rev().take(seen.lines().count()).collect();
        for (saved, seen) in last.iter().rev().zip(seen.lines()) {
            let (time, message) = saved.split_once(' ').unwrap();
            assert!(time.ends_with('Z') && time.contains('T'), "{time}");
            assert_eq!(message, seen.replace(SERIAL, "[redacted]"));
        }
        assert_eq!(saved.matches(LISTENING).count(), restart);
    }
    let mode = std::fs::metadata(&log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_folder_never_stops_the_service_or_stop() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("logs");
    let log = folder.join("print.log");
    // Missing from the start: the service runs and says so in its window.
    let mut running = Running::start(root.path(), &simulated(), "127.0.0.1:0", &log);
    let address = running.address();
    let seen = running.seen();
    assert!(seen.contains("Cannot write the log file"), "{seen}");
    let (code, stopped) = act(&address, "stop").await;
    assert_eq!(code, 200, "{stopped}");
    assert_eq!(stopped["state"], "idle");
    let (code, cleared) = act(&address, "clear").await;
    assert_eq!(code, 204, "{cleared}");
    std::fs::create_dir(&folder).unwrap();
    saved(&log, "messages were not saved.");
    std::fs::remove_dir_all(&folder).unwrap();
    running.terminate();
}

#[test]
fn a_failed_start_is_explained_in_the_file() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("print.log");
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = taken.local_addr().unwrap().to_string();
    let mut running = Running::start(root.path(), &simulated(), &listen, &log);
    assert_eq!(running.end().code(), Some(1));
    saved(&log, "Cannot listen on");
    // Values of an unreadable config are not known, so its error is not repeated.
    let config = simulated().replace("name=", "unknown='x'\nname=");
    let mut running = Running::start(root.path(), &config, &listen, &log);
    assert_eq!(running.end().code(), Some(1));
    assert!(running.seen().contains("unknown field"));
    let text = saved(&log, "Run dutchman-print config-check");
    assert!(!text.contains("unknown field"), "{text}");
}

#[test]
fn refused_paths_end_serve_before_it_contacts_a_printer() {
    let root = tempfile::tempdir().unwrap();
    let printer = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    printer.set_nonblocking(true).unwrap();
    let config = format!(
        "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='elegoo-sdcp'\nhost='127.0.0.1'\nport={}\nprofile='resin'\n",
        printer.local_addr().unwrap().port()
    );
    let real = root.path().join("real");
    std::fs::write(&real, "keep").unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    for (path, why) in [
        (root.path().to_path_buf(), "it is a folder"),
        (link, "it is a link"),
        (
            root.path().join("data/safety.json"),
            "Print keeps its own files there",
        ),
    ] {
        let mut running = Running::start(root.path(), &config, "127.0.0.1:0", &path);
        assert_eq!(running.end().code(), Some(1));
        let seen = running.seen();
        assert!(seen.contains(why), "{seen}");
        assert!(!seen.contains(LISTENING), "{seen}");
        let contact = printer.accept().map(|_| ()).unwrap_err();
        assert_eq!(contact.kind(), std::io::ErrorKind::WouldBlock);
    }
    assert_eq!(std::fs::read(&real).unwrap(), b"keep");
    assert!(!root.path().join("data/safety.json").exists());
}
