//! Queue commands use only the queue server, including on refused confirmations.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

fn run(server: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "backend = { kind = 'simulated' }\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .args(["queue", "--server", server])
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn exchange(args: &[&str], replies: &[(u16, &str)]) -> (Output, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}/", listener.local_addr().unwrap());
    let replies: Vec<_> = replies.iter().map(|(s, b)| (*s, b.to_string())).collect();
    let worker = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut bytes = Vec::new();
            loop {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
                if bytes.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let header = String::from_utf8(bytes).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(|s| s.parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut payload = vec![0; length];
            stream.read_exact(&mut payload).unwrap();
            requests.push(format!("{header}{}", String::from_utf8(payload).unwrap()));
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        listener.set_nonblocking(true).unwrap();
        (listener, requests)
    });
    let output = run(&server, args);
    let (listener, requests) = worker.join().unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    (output, requests)
}

#[test]
fn list_proposals_remove_move_and_response_errors() {
    for (args, path) in [
        (vec!["list"], "GET /api/v1/queue "),
        (vec!["proposals"], "GET /api/v1/queue/proposals "),
        (
            vec!["remove", "a/b é"],
            "DELETE /api/v1/queue/a%2Fb%20%C3%A9 ",
        ),
        (vec!["move", "entry", "2"], "POST /api/v1/queue/entry/move "),
    ] {
        let (out, requests) = exchange(&args, &[(200, "{}")]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(requests[0].starts_with(path));
        if args[0] == "move" {
            assert!(requests[0].ends_with("{\"position\":2}"));
        }
    }
    for (status, body, error) in [
        (
            400,
            "{\"error\":\"Queue is full. Remove an entry.\"}",
            "Queue is full. Remove an entry.",
        ),
        (403, "{}", "The queue server refused the request."),
        (200, "bad", "Cannot read queue JSON."),
    ] {
        let (out, _) = exchange(&["list"], &[(status, body)]);
        assert!(!out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            format!("dutchman-print: {error}")
        );
    }
    assert!(exchange(&["list"], &[(204, "")]).0.status.success());
    let out = run("https://127.0.0.1", &["list"]);
    assert!(String::from_utf8_lossy(&out.stderr)
        .contains("Use an HTTP server URL on a trusted local network."));
}

#[test]
fn add_uploads_before_queueing_and_requires_job_id() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("model.3mf");
    std::fs::write(&file, b"synthetic model").unwrap();
    let args = [
        "add",
        file.to_str().unwrap(),
        "--printer",
        "a/b",
        "--target",
        "group",
        "--profile",
        "draft",
        "--kind",
        "gcode",
    ];
    let (out, requests) = exchange(&args, &[(200, "{\"id\":\"job\"}"), (200, "{}")]);
    assert!(out.status.success());
    assert!(requests[0].starts_with("POST /api/v1/jobs?printer=a%2Fb "));
    assert!(requests[0].contains("model/3mf"));
    assert!(requests[0].ends_with("synthetic model"));
    let body: serde_json::Value =
        serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"job":"job","target":"group","profile":"draft","kind":"gcode"})
    );
    let (out, _) = exchange(&args, &[(200, "{}")]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot read the prepared job id."));
    let out = run(
        "http://127.0.0.1:1",
        &[
            "add",
            dir.path().join("missing").to_str().unwrap(),
            "--printer",
            "p",
        ],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot open the 3MF file."));
}

#[test]
fn dispatch_confirmation_fields_and_bed_clear_order() {
    for bed in [false, true] {
        let mut args = vec!["dispatch", "entry", "--printer", "p", "--yes"];
        let mut replies = vec![];
        if bed {
            args.push("--bed-clear");
            replies.extend([
                (200, "{\"summary\":\"Clear bed\",\"id\":\"clear\"}"),
                (200, "{}"),
            ]);
        }
        replies.extend([
            (200, "{\"summary\":\"Start job\",\"id\":\"start\"}"),
            (200, "{}"),
        ]);
        let (out, requests) = exchange(&args, &replies);
        assert!(out.status.success());
        assert!(requests
            .last()
            .unwrap()
            .starts_with("POST /api/v1/queue/entry/dispatch "));
        assert!(requests
            .last()
            .unwrap()
            .to_ascii_lowercase()
            .contains("plugin-confirmation:"));
        assert!(requests
            .last()
            .unwrap()
            .ends_with("{\"confirmation\":\"start\"}"));
        if bed {
            assert!(requests[1].starts_with("POST /api/v1/printers/p/clear "));
        }
        for (body, yes, error) in [
            ("{}", true, "Cannot read confirmation summary."),
            (
                "{\"summary\":\"Review\"}",
                true,
                "Cannot read the confirmation id.",
            ),
            (
                "{\"summary\":\"Review\",\"id\":\"id\"}",
                false,
                "This action needs confirmation on a terminal.",
            ),
        ] {
            let mut args = vec!["dispatch", "entry", "--printer", "p"];
            if yes {
                args.push("--yes");
            }
            if bed {
                args.push("--bed-clear");
            }
            let (out, requests) = exchange(&args, &[(200, body)]);
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains(error));
            assert_eq!(requests.len(), 1);
        }
    }
}
