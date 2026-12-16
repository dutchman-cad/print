//! Service status uses synthetic loopback health responses only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::io::{Read, Write};

#[test]
fn service_save_failure_is_visible_in_text_and_json() {
    for json in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(30)))
                .unwrap();
            socket
                .set_write_timeout(Some(std::time::Duration::from_secs(30)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.extend_from_slice(&byte);
                assert!(request.len() < 16384);
            }
            assert!(request.starts_with(b"GET /healthz HTTP/1.1\r\n"));
            let body = r#"{"service":"dutchman-print","api":1,"last_save_failed_at":1700000000,"future":true}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut drain = Vec::new();
            let _ = socket.read_to_end(&mut drain);
        });
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command.args(["status", "--server", &format!("http://{address}")]);
        command.env_remove("DUTCHMAN_PRINT_PASSWORD");
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        worker.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if json {
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["last_save_failed_at"], 1700000000u64);
            assert_eq!(report["future"], true);
        } else {
            let text = String::from_utf8(output.stdout).unwrap();
            assert_eq!(
                text.matches("The service could not save its state at ")
                    .count(),
                1
            );
            assert!(text.contains("Check the private data folder's free space and write access."));
            let guide = include_str!("../../../docs/print.md");
            let example = guide
                .split_once("```console\n$ dutchman-print status --server http://127.0.0.1:8730\n")
                .unwrap()
                .1
                .split_once("\n```")
                .unwrap()
                .0;
            // The timestamp depends on the runner's local offset; the guidance does not.
            let (prefix, suffix) = example.split_once("2023-11-14T22:13:20Z").unwrap();
            let diagnostic = text.lines().find(|line| line.starts_with(prefix)).unwrap();
            assert!(diagnostic.ends_with(suffix), "{diagnostic}");
        }
    }
}
