//! Queue commands use only the queue server, including on refused confirmations.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

fn run(server: &str, args: &[&str]) -> Output {
    run_with_password(server, args, None)
}

fn run_with_password(server: &str, args: &[&str], password: Option<&str>) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "backend = { kind = 'simulated' }\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .arg("--config")
        .arg(config)
        .args(["queue", "--server", server])
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null());
    if let Some(password) = password {
        command.env("DUTCHMAN_PRINT_PASSWORD", password);
    }
    command.output().unwrap()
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
                .set_read_timeout(Some(std::time::Duration::from_secs(30)))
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
        assert_eq!(
            out.status.code(),
            Some(0),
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
        assert_eq!(out.status.code(), Some(1));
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
    assert_eq!(out.status.code(), Some(0));
    assert!(requests[0].starts_with("POST /api/v1/jobs?printer=a%2Fb&name=model%2E3mf "));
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
fn copies_are_uploaded_once_and_queued_in_one_request() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("wall bracket.3mf");
    std::fs::write(&file, b"synthetic model").unwrap();
    let path = file.to_str().unwrap();
    let args = ["add", path, "--printer", "p", "--copies", "20"];
    let (out, requests) = exchange(&args, &[(201, "{\"id\":\"job\"}"), (201, "[]")]);
    assert_eq!(out.status.code(), Some(0));
    assert!(requests[0].starts_with("POST /api/v1/jobs?printer=p&name=wall%20bracket%2E3mf "));
    let body: serde_json::Value =
        serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"job":"job","target":"any","profile":null,"kind":null,"copies":20})
    );
    for copies in ["0", "101"] {
        let args = ["add", path, "--printer", "p", "--copies", copies];
        let (out, _) = exchange(&args, &[]);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("1..=100"));
    }
}

#[test]
fn remove_can_take_every_unstarted_copy() {
    let args = ["remove", "entry", "--unstarted-copies"];
    let (out, requests) = exchange(&args, &[(200, "[]")]);
    assert_eq!(out.status.code(), Some(0));
    assert!(requests[0].starts_with("DELETE /api/v1/queue/entry?copies=unstarted "));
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
        assert_eq!(out.status.code(), Some(0));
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
            assert_eq!(out.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&out.stderr).contains(error));
            assert_eq!(requests.len(), 1);
        }
    }
}

#[test]
fn transport_failures_have_specific_messages() {
    let out = run("http://bad host", &["list"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "dutchman-print: Use an HTTP server URL."
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let out = run(&server, &["list"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "dutchman-print: Cannot connect to the queue server."
    );
    for (reply, message) in [
        (
            "not HTTP\r\n\r\n",
            "Queue request failed. Read status before another dispatch.",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}",
            "Cannot read the queue response.",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(30)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
                assert!(header.len() < 65536);
            }
            stream.write_all(reply.as_bytes()).unwrap();
            // Windows resets a socket closed with unread input, so drain until the client closes.
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let _ = stream.read_to_end(&mut Vec::new());
        });
        let out = run(&server, &["list"]);
        worker.join().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            format!("dutchman-print: {message}")
        );
    }
}

#[test]
fn password_is_encoded_in_authorization_header() {
    use base64::Engine as _;
    let password = format!("synthetic-{}", std::process::id());
    let expected = format!(
        "authorization: Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("dutchman:{password}"))
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
            assert!(bytes.len() < 65536);
        }
        let request = String::from_utf8(bytes).unwrap();
        assert!(request.lines().any(|line| line == expected));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
            .unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let _ = stream.read_to_end(&mut Vec::new());
    });
    let out = run_with_password(&server, &["list"], Some(&password));
    worker.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains(&password));
}

#[cfg(unix)]
#[test]
fn add_refuses_unreadable_directory_and_oversized_file_before_contacting_server() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("oversized.3mf");
    std::fs::File::create(&file)
        .unwrap()
        .set_len((200 << 20) + 1)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    for (path, message) in [
        (dir.path(), "Cannot read the 3MF file."),
        (file.as_path(), "Choose a 3MF file of at most 200 MiB."),
    ] {
        let out = run(&server, &["add", path.to_str().unwrap(), "--printer", "p"]);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            format!("dutchman-print: {message}")
        );
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn nonterminal_confirmations_send_no_action() {
    for bed_clear in [false, true] {
        let mut args = vec!["dispatch", "entry", "--printer", "p"];
        if bed_clear {
            args.push("--bed-clear");
        }
        let (out, requests) = exchange(
            &args,
            &[(
                201,
                r#"{"id":"confirmation","summary":"Confirm synthetic action"}"#,
            )],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("This action needs confirmation on a terminal. Use --yes to confirm on the command line."));
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with(if bed_clear {
            "POST /api/v1/confirmations "
        } else {
            "POST /api/v1/queue/entry/confirmations "
        }));
    }
}

#[test]
fn unavailable_queue_server_has_specific_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let out = run(&server, &["list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot connect to the queue server."));
}

#[test]
fn dispatch_preserves_not_sent_in_json_errors() {
    for sent in [Some(false), Some(true), None] {
        let mut problem = serde_json::json!({"error":"Read fresh status and confirm again."});
        if let Some(sent) = sent {
            problem["sent"] = serde_json::json!(sent);
        }
        let body = problem.to_string();
        let (out, requests) = exchange(
            &["dispatch", "entry", "--printer", "p", "--yes"],
            &[
                (200, r#"{"summary":"Start job","id":"start"}"#),
                (409, &body),
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["error"], problem["error"]);
        assert_eq!(
            value.get("sent"),
            if sent == Some(false) {
                Some(&serde_json::Value::Bool(false))
            } else {
                None
            }
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .any(|line| line == "Nothing was sent to the printer."),
            sent == Some(false)
        );
    }
}

fn dispatch_does_not_repeat_not_sent_message(message: &str) {
    let body = serde_json::json!({"error": message, "sent": false}).to_string();
    let (out, requests) = exchange(
        &["dispatch", "entry", "--printer", "p", "--yes"],
        &[
            (200, r#"{"summary":"Start job","id":"start"}"#),
            (409, &body),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(requests.len(), 2);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value, serde_json::json!({"error": message, "sent": false}));
    // With --yes the confirmation summary is echoed first; the failure itself
    // must then appear exactly once and without a second "nothing was sent".
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.trim(),
        format!("Start job\ndutchman-print: {message}")
    );
}

#[test]
fn dispatch_does_not_repeat_nothing_was_sent() {
    for message in [
        "Nothing was sent; read fresh status and confirm again.",
        "NOTHING WAS SENT; read fresh status and confirm again.",
    ] {
        dispatch_does_not_repeat_not_sent_message(message);
    }
}

#[test]
fn dispatch_does_not_repeat_not_sent() {
    for message in [
        "Command not sent; read fresh status and confirm again.",
        "Command NoT SeNt; read fresh status and confirm again.",
    ] {
        dispatch_does_not_repeat_not_sent_message(message);
    }
}

#[test]
fn dispatch_does_not_repeat_was_not_sent() {
    for message in [
        "Command was not sent; read fresh status and confirm again.",
        "Command WAS NOT SENT; read fresh status and confirm again.",
    ] {
        dispatch_does_not_repeat_not_sent_message(message);
    }
}

#[test]
fn add_names_the_job_after_the_file() {
    // A job named "input.3mf" left the Start question unable to say which part it was.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Lid & gear.3MF");
    std::fs::write(&file, b"synthetic model").unwrap();
    let (out, requests) = exchange(
        &["add", file.to_str().unwrap(), "--printer", "p"],
        &[(200, "{\"id\":\"job\"}"), (200, "{}")],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        requests[0].starts_with("POST /api/v1/jobs?printer=p&name=Lid%20%26%20gear%2E3MF "),
        "{}",
        requests[0]
    );
}

#[test]
fn add_sends_an_stl_with_its_own_content_type() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("part.STL");
    std::fs::write(&file, "synthetic stl").unwrap();
    let args = ["add", file.to_str().unwrap(), "--printer", "p"];
    let (out, requests) = exchange(&args, &[(200, "{\"id\":\"job\"}"), (200, "{}")]);
    assert_eq!(out.status.code(), Some(0));
    assert!(requests[0].contains("model/stl"));
    assert!(!requests[0].contains("model/3mf"));
    assert!(requests[0].ends_with("synthetic stl"));
    std::fs::remove_file(&file).unwrap();
    let out = run("http://127.0.0.1:1", &args);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot open the STL file."));
}

#[test]
fn a_sliced_file_is_queued_only_for_its_own_printer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lid.gcode");
    std::fs::write(&file, b"G1 X0\n").unwrap();
    let path = file.to_str().unwrap();
    let target = |request: &str| {
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        body["target"].as_str().unwrap().to_owned()
    };
    let sliced = "{\"id\":\"job\",\"estimate\":{\"sliced\":true}}";
    for extra in [&[][..], &["--target", "p"]] {
        let args = [&["add", path, "--printer", "p"], extra].concat();
        let (out, requests) = exchange(&args, &[(201, sliced), (201, "{}")]);
        assert_eq!(out.status.code(), Some(0));
        assert!(requests[0].starts_with("POST /api/v1/jobs?printer=p&name=lid%2Egcode "));
        assert!(requests[0].contains("content-type: text/x.gcode\r\n"));
        assert_eq!(target(&requests[1]), "p");
    }
    // Refused before anything is sent.
    for (extra, message) in [
        (
            ["--target", "any"],
            "Use --target p, or leave --target out.",
        ),
        (
            ["--target", "other"],
            "Use --target p, or leave --target out.",
        ),
        (["--profile", "Draft"], "Leave out --profile."),
    ] {
        let args = [&["add", path, "--printer", "p"], &extra[..]].concat();
        let (out, _) = exchange(&args, &[]);
        assert_eq!(out.status.code(), Some(1));
        let error = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(error.contains(message), "{error}");
    }
    // Only the server can tell that a 3MF is already sliced.
    let file = dir.path().join("lid.gcode.3mf");
    std::fs::write(&file, b"synthetic").unwrap();
    let args = ["add", file.to_str().unwrap(), "--printer", "p"];
    let (out, requests) = exchange(&args, &[(201, sliced), (201, "{}")]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(target(&requests[1]), "p");
}
