//! The icon program from start to quit, with a stand-in for the browser opener.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Ten free ports in a row, away from a Print that may run on this computer.
fn free_ports() -> u16 {
    for _ in 0..200 {
        let any = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let first = any.local_addr().unwrap().port();
        drop(any);
        let Some(last) = first.checked_add(9) else {
            continue;
        };
        if (first..=last).all(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()) {
            return first;
        }
    }
    panic!("no ten free ports in a row");
}

fn app(root: &Path, first_port: u16, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print-app"))
        .args(arguments)
        .args(["--first-port", &first_port.to_string()])
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env_remove("DUTCHMAN_PRINT_DATA")
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("OPENED", root.join("opened"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        )
        .output()
        .unwrap()
}

fn opened(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join("opened"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_double_click_shows_the_page_and_quit_ends_the_service() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    std::fs::create_dir(root.join("bin")).unwrap();
    let opener = root.join("bin/xdg-open");
    std::fs::write(&opener, "#!/bin/sh\necho \"$1\" >> \"$OPENED\"\n").unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
    let port = free_ports();
    let page = format!("http://127.0.0.1:{port}/farm");

    // The program ends each time, as macOS needs, and the service goes on.
    for times in 1..=2 {
        let output = app(root, port, &["--background"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(opened(root), vec![page.clone(); times]);
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok());
    }
    assert!(root.join("config/dutchman-print/config.toml").is_file());
    assert!(root.join("data/dutchman-print/app.id").is_file());
    let log = std::fs::read_to_string(root.join("data/dutchman-print/app.log")).unwrap();
    assert!(log.contains("Dutchman Print data: "), "{log}");

    let output = app(root, port, &["--quit"]);
    assert!(output.status.success(), "{output:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok() {
        assert!(Instant::now() < deadline, "the service is still running");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Quitting when nothing runs is fine, and opens nothing.
    assert!(app(root, port, &["--quit"]).status.success());
    assert_eq!(opened(root).len(), 2);

    // A setup that cannot start says so once, in a page of its own.
    std::fs::write(root.join("config/dutchman-print/config.toml"), "damaged").unwrap();
    let output = app(root, port, &["--background"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let pages = opened(root);
    assert_eq!(pages.len(), 3, "{pages:?}");
    let error = pages[2].strip_prefix("file://").unwrap();
    let text = std::fs::read_to_string(error).unwrap();
    assert!(text.contains("config.toml"), "{text}");
}
