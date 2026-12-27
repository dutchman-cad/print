//! Synthetic local files and mock services only. No printer connections.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use std::process::Command;
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
}

fn accept(listener: &std::net::TcpListener) -> std::net::TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                return socket;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Err(e) => panic!("Synthetic service did not receive a request: {e}"),
        }
    }
}

#[test]
fn shell_tools_work_without_config_and_do_not_initialize_storage() {
    let root = tempfile::tempdir().unwrap();
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = cli()
            .env("DUTCHMAN_PRINT_CONFIG", root.path().join("missing.toml"))
            .env("DUTCHMAN_PRINT_DATA", root.path().join("absent"))
            .args(["completions", shell])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("_complete"));
        assert!(!root.path().join("absent").exists());
    }
    let output = cli().arg("manpage").output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with(".TH DUTCHMAN-PRINT 1"));
    for command in ["watch", "inspect", "doctor", "care"] {
        assert!(text.contains(command), "Missing manual entry: {command}");
    }
    assert!(!text.contains("_complete"));
    let output = cli().args(["_complete", "--", ""]).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for name in [
        "watch",
        "inspect",
        "doctor",
        "care",
        "queue",
        "completions",
        "manpage",
        "history",
    ] {
        assert!(text.lines().any(|s| s == name), "{text}");
    }
}

#[test]
fn local_id_completion_is_bounded_and_damage_does_not_open_a_backend() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    std::fs::write(&config,"[backend]\nkind='simulated'\n[[printers]]\nid='workbench'\nname='Workbench'\nmodel='Synthetic'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let id = "a".repeat(32);
    std::fs::create_dir(root.path().join(&id)).unwrap();
    std::fs::write(
        root.path().join("queue.json"),
        format!(r#"[{{"id":"{id}","future":"ignored"}}]"#),
    )
    .unwrap();
    for (words, expected) in [
        (vec!["stop", "w"], "workbench".to_owned()),
        (vec!["status", "a"], id.clone()),
        (vec!["queue", "remove", "a"], id.clone()),
    ] {
        let output = cli()
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(root.path())
            .args(["_complete", "--"])
            .args(words)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
    }
    std::fs::write(root.path().join("queue.json"), "damaged").unwrap();
    let output = cli()
        .arg("--data-dir")
        .arg(root.path())
        .args(["_complete", "--", "queue", "remove", ""])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn until_plain_and_bell_exit_against_a_simulated_service() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let mut socket = accept(&listener);
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 8192);
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("GET "));
            let body = if request.starts_with("GET /api/v1/printers ") {
                r#"[{"id":"demo","name":"Part\u001b]0;title\u0007","state":"idle"}]"#
            } else {
                "[]"
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let output = cli()
        .args([
            "watch",
            "--plain",
            "--until",
            "idle",
            "--bell",
            "--server",
            &format!("http://{address}"),
        ])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.contains(&27));
    assert!(output.stdout.ends_with(b"\x07"));
}

#[cfg(unix)]
#[test]
fn terminal_modes_and_display_restore_on_quit_interrupt_and_error() {
    for case in [
        "quit",
        "interrupt",
        "terminate",
        "hangup",
        "error",
        "suspend",
        "no-color",
        "resize",
    ] {
        let root = tempfile::tempdir().unwrap();
        let output = Command::new("python3")
            .args(["-I", "-c", include_str!("../src/watch/pty_test.py")])
            .arg(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg(case)
            .arg(root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn closed_output_pipe_exits_without_waiting_for_a_service() {
    use std::process::Stdio;
    let mut child = cli()
        .args(["watch", "--plain", "--server", "http://127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            panic!("Closed output did not end watch");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!child.wait().unwrap().success());
}

#[test]
fn done_condition_reports_success_and_unsuccessful_endings() {
    use std::io::{Read as _, Write as _};
    for (state, expected) in [("done", 0), ("failed", 1), ("cancelled", 1), ("ended", 1)] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let id = "a".repeat(32);
        let report = format!(r#"{{"id":"{id}","state":"{state}"}}"#);
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let mut socket = accept(&listener);
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .unwrap();
                let mut header = Vec::new();
                let mut byte = [0];
                while !header.ends_with(b"\r\n\r\n") {
                    assert!(header.len() < 8192);
                    socket.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                let header = String::from_utf8(header).unwrap();
                assert!(header.starts_with("GET "));
                let body = if header.starts_with("GET /api/v1/jobs/") {
                    report.as_str()
                } else if header.starts_with("GET /api/v1/printers ") {
                    r#"[{"id":"demo","name":"Demo","state":"idle"}]"#
                } else {
                    "[]"
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let output = cli()
            .args([
                "watch",
                "--until",
                &format!("done:{id}"),
                "--server",
                &format!("http://{address}"),
            ])
            .output()
            .unwrap();
        server.join().unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{state}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.contains(&27));
    }
}
