use super::*;
use events::{Decoder, Event, View};
use render::{draw, Size};
use serde_json::json;

fn fixture() -> Snapshot {
    Snapshot {
        printers: vec![
            json!({"id":"workbench", "name":"Workbench", "state":"printing", "progress":0.25, "seconds_left":120}),
        ],
        fresh: true,
        queue_fresh: true,
        read_at: 0,
        utc_offset: 0,
        ..Snapshot::default()
    }
}
fn picture(size: Size) -> String {
    format!(
        "{}\n",
        draw(&fixture(), size, &View::default(), None, None, false).join("\n")
    )
}

#[test]
fn stored_pictures_and_guide_are_the_actual_view() {
    let small = picture(Size {
        columns: 40,
        rows: 10,
    });
    assert_eq!(small, include_str!("pictures/40x10.txt"));
    assert_eq!(
        picture(Size {
            columns: 80,
            rows: 16
        }),
        include_str!("pictures/80x16.txt")
    );
    let guide = include_str!("../../../../docs/print.md");
    let block = guide
        .split("<!-- watch-picture -->\n```text\n")
        .nth(1)
        .unwrap()
        .split("```\n<!-- /watch-picture -->")
        .next()
        .unwrap();
    assert_eq!(
        block, small,
        "Update the guide picture with the pure renderer's output"
    );
}

#[test]
fn every_size_and_selection_fits_with_64_hostile_printers() {
    let mut data = fixture();
    data.printers = (0..64).map(|i| json!({"id":format!("p{i}"), "name":format!("P{i}\u{1b}]0;title\u{7}\r\n\u{9b}2J\u{202e}界"), "state":"printing", "progress":1.7,"seconds_left":u64::MAX})).collect();
    data.queue = vec![json!({"name":"part\u{1b}[2J", "target":"any", "id":"entry"})];
    data.history = vec![json!({"job_name":"bad\r\nfile", "outcome":"failed", "printer":"p0"})];
    data.messages = vec!["bad\u{1b}[2J\u{7}".into()];
    for columns in 40..=100 {
        for rows in 10..=26 {
            for selected in [0, 31, 63, usize::MAX] {
                let lines = draw(
                    &data,
                    Size { columns, rows },
                    &View {
                        selected,
                        ..View::default()
                    },
                    None,
                    None,
                    false,
                );
                assert_eq!(lines.len(), rows);
                assert!(lines
                    .iter()
                    .all(|s| s.len() < columns && s.is_ascii() && !s.contains(char::is_control)));
                let wanted = selected.min(63);
                assert!(lines
                    .iter()
                    .any(|s| s.starts_with(&format!("> P{wanted} "))));
            }
        }
    }
    let lines = draw(
        &data,
        Size {
            columns: 120,
            rows: 1000,
        },
        &View::default(),
        None,
        None,
        true,
    );
    assert!(lines.iter().any(|s| s.contains("P63")));
    assert!(!lines.join("\n").contains('\u{1b}'));
}

#[test]
fn navigation_is_only_events_and_cannot_send_an_action() {
    let mut decoder = Decoder::default();
    let mut view = View::default();
    for (bytes, event) in [
        (b"\x1b[A".as_slice(), Event::Previous),
        (b"\x1b[B", Event::Next),
        (b"\x1b[C", Event::Next),
        (b"\x1b[D", Event::Previous),
        (b"\t", Event::Next),
        (b"\r", Event::Details),
        (b"?", Event::Help),
        (b"s", Event::StopCommand),
    ] {
        let events = bytes
            .iter()
            .filter_map(|b| decoder.feed(*b))
            .collect::<Vec<_>>();
        assert_eq!(events, [event]);
        assert!(!view.apply(event, 64));
    }
    view.selected = 0;
    view.apply(Event::Previous, 64);
    assert_eq!(view.selected, 63);
    view.apply(Event::Next, 64);
    assert_eq!(view.selected, 0);
    view.apply(Event::Next, 0);
    assert_eq!(view.selected, 0);
    for byte in b"start cancel stop pause resume\x1b[9~" {
        // Only the documented letters can navigate, never a machine command.
        let event = decoder.feed(*byte);
        assert!(!matches!(event, Some(Event::Quit)));
    }
    assert!(view.apply(Event::Quit, 64));
}

#[test]
fn diff_writes_only_changed_rows_and_clears_removed_rows() {
    let before = vec!["header".into(), "old".into(), "removed".into()];
    let after = vec!["header".into(), "new".into()];
    assert!(terminal::changed_lines(&before, &before, false).is_empty());
    assert_eq!(
        terminal::changed_lines(&before, &after, false),
        b"\x1b[2;1H\x1b[2Knew\x1b[3;1H\x1b[2K"
    );
    assert!(!terminal::changed_lines(&[], &after, false)
        .windows(5)
        .any(|b| b == b"\x1b[36m"));
    assert!(terminal::changed_lines(&[], &after, true)
        .windows(5)
        .any(|b| b == b"\x1b[36m"));
}

#[test]
fn end_times_follow_the_computers_time_zone() {
    let size = Size {
        columns: 80,
        rows: 16,
    };
    let mut data = fixture();
    data.utc_offset = -5 * 3600;
    let text = draw(&data, size, &View::default(), None, None, false).join("\n");
    assert!(text.contains("| local time"), "{text}");
    assert!(text.contains("end 19:02"), "{text}");
    assert!(!text.contains("19:02Z"), "{text}");
}
#[test]
fn a_read_without_the_needed_report_is_not_an_answer() {
    let job = Until::Done("a".repeat(32));
    let mut data = Snapshot::default();
    assert!(data.unread(&Until::Idle) && data.unread(&job));
    data.fresh = true;
    assert!(data.unread(&Until::Idle) && data.unread(&job));
    data.queue_fresh = true;
    data.watched_job = Some(json!({}));
    assert!(!data.unread(&Until::Idle) && !data.unread(&job));
}
#[test]
fn scripts_wait_only_for_known_fresh_outcomes() {
    let mut data = fixture();
    assert_eq!(data.finished(&Until::Idle), None);
    data.printers[0]["state"] = json!("idle");
    assert_eq!(data.finished(&Until::Idle), Some(0));
    data.queue.push(json!({"id":"q"}));
    assert_eq!(data.finished(&Until::Idle), None);
    data.queue.clear();
    data.queue_fresh = false;
    assert_eq!(data.finished(&Until::Idle), None);
    let until = Until::Done("a".repeat(32));
    for (state, code) in [
        ("ready", None),
        ("printing", None),
        ("paused", None),
        ("done", Some(0)),
        ("failed", Some(1)),
        ("cancelled", Some(1)),
        ("ended", Some(1)),
    ] {
        data.watched_job = Some(json!({"state":state}));
        assert_eq!(data.finished(&until), code);
    }
    data.fresh = false;
    assert_eq!(data.finished(&until), None);
    assert!(parse_until("done:../../bad").is_err());
    assert!(parse_until("done:ready").is_err());
    assert!(parse_until(&format!("done:{}", "a".repeat(32))).is_ok());
    assert_eq!(parse_until("idle").unwrap(), Until::Idle);
}

#[test]
fn details_unknown_values_and_resizes_remain_plain_words() {
    let mut data = fixture();
    data.printers[0]["slots"] = json!(["A1", "A2"]);
    data.printers[0]["current_layer"] = json!(7);
    data.printers[0]["total_layers"] = json!(20);
    data.printers[0]["nozzle_temperature"] = json!(210);
    data.printers[0]["last_error"] = json!("Synthetic error\u{1b}[2J");
    let lines = draw(
        &data,
        Size {
            columns: 100,
            rows: 16,
        },
        &View {
            details: true,
            ..View::default()
        },
        None,
        None,
        false,
    )
    .join("\n");
    assert!(lines.contains("Layers: 7 / 20"));
    assert!(lines.contains("Slots: A1, A2"));
    assert!(lines.contains("Notes: not supported yet"));
    assert!(lines.contains("Synthetic error [2J"));
    assert!(draw(
        &data,
        Size {
            columns: 20,
            rows: 5
        },
        &View::default(),
        None,
        None,
        false
    )[0]
    .contains("Resize"));
    data.printers[0]["state"] = json!("paused");
    let lines = draw(
        &data,
        Size {
            columns: 100,
            rows: 16,
        },
        &View::default(),
        None,
        None,
        false,
    )
    .join("\n");
    assert!(lines.contains("after resume"));
    assert!(!lines.contains("end 00:"));
}

#[test]
fn completion_tree_follows_real_commands_flags_and_value_sets() {
    use clap::{Arg, Command};
    let mut tree = Command::new("test")
        .subcommand(Command::new("new-command").arg(Arg::new("printer").long("printer")))
        .subcommand(Command::new("hidden").hide(true))
        .subcommand(Command::new("format").arg(Arg::new("kind").value_parser(["json", "text"])));
    tree.build();
    let (values, kind) = shell::candidates(&tree, &["".into()]);
    assert!(values.contains(&"new-command".into()));
    assert!(!values.contains(&"hidden".into()));
    assert!(kind.is_none());
    let (values, kind) = shell::candidates(
        &tree,
        &["new-command".into(), "--printer".into(), "w".into()],
    );
    assert!(values.is_empty());
    assert_eq!(kind.as_deref(), Some("printer"));
    assert_eq!(
        shell::candidates(&tree, &["format".into(), "".into()]).0,
        ["json", "text"]
    );
}

#[tokio::test]
async fn status_client_only_gets_existing_routes_and_ignores_unknown_fields() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let mut paths = Vec::new();
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 8192);
                header.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(header).unwrap();
            assert!(request.starts_with("GET "));
            let path = request.split_whitespace().nth(1).unwrap().to_owned();
            let body = if path == "/api/v1/printers" {
                r#"[{"id":"demo","name":"Demo","state":"idle","future":42}]"#
            } else {
                "[]"
            };
            paths.push(path);
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        paths
    });
    let client = client::Client::new(&format!("http://{address}"), "dutchman").unwrap();
    let data = client.snapshot(&Snapshot::default(), None).await;
    assert!(data.fresh);
    assert!(data.queue_fresh);
    assert_eq!(data.finished(&Until::Idle), Some(0));
    let mut paths = peer.await.unwrap();
    paths.sort();
    assert_eq!(
        paths,
        [
            "/api/v1/history?limit=10",
            "/api/v1/printers",
            "/api/v1/queue?details=true"
        ]
    );
}

#[test]
fn stop_command_preserves_arguments_and_cannot_inject_shell_syntax() {
    let command = render::stop_command(
        "workbench",
        Some(Path::new("/config/my \"$(`part`)\".toml")),
        Some(Path::new("/data folder")),
    );
    assert_eq!(command,"dutchman-print --config \"/config/my \\\"\\$(\\`part\\`)\\\".toml\" --data-dir \"/data folder\" stop workbench");
    for id in ["--yes", "x;echo injected", "x\nforged", "$(bad)"] {
        assert!(!render::stop_command(id, None, None).starts_with("dutchman-print"));
    }
    let data = fixture();
    let view = View {
        stop: true,
        ..View::default()
    };
    let lines = draw(
        &data,
        Size {
            columns: 40,
            rows: 10,
        },
        &view,
        Some(Path::new("/a long config.toml")),
        None,
        false,
    );
    let displayed = lines
        .iter()
        .skip(2)
        .take_while(|s| !s.starts_with("Confirm there"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        displayed.replace("\\\n", ""),
        render::stop_command("workbench", Some(Path::new("/a long config.toml")), None)
    );
}

#[tokio::test]
async fn failed_and_stalled_service_replies_are_bounded_and_keep_last_data_stale() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 8192);
                header.push(socket.read_u8().await.unwrap());
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nbroken!",
                )
                .await
                .unwrap();
        }
    });
    let client = client::Client::new(&format!("http://{address}"), "dutchman").unwrap();
    let previous = fixture();
    let next = client.snapshot(&previous, None).await;
    peer.await.unwrap();
    assert!(!next.fresh);
    assert!(!next.queue_fresh);
    assert_eq!(next.printers, previous.printers);
    assert_eq!(next.messages.len(), 3);
    assert_eq!(next.finished(&Until::Idle), None);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 8192);
            header.push(socket.read_u8().await.unwrap());
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2097153\r\n\r\n")
            .await
            .unwrap();
        // The HTTP body advertises more than the cap; there is no need to allocate it.
    });
    let client = client::Client::new(&format!("http://{address}"), "dutchman").unwrap();
    assert!(client.get("/api/v1/printers").await.is_err());
    peer.await.unwrap();
}

#[tokio::test]
async fn stalled_read_times_out_without_leaving_a_connection_task() {
    use tokio::io::AsyncReadExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready, received) = tokio::sync::oneshot::channel();
    let peer = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 8192);
            header.push(socket.read_u8().await.unwrap());
        }
        ready.send(()).unwrap();
        // Client cancellation must close the connection while the peer stays open.
        assert!(socket.read_u8().await.is_err());
    });
    let request = tokio::spawn(async move {
        client::Client::new(&format!("http://{address}"), "dutchman")
            .unwrap()
            .get("/api/v1/printers")
            .await
    });
    received.await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(21)).await;
    assert!(request.await.unwrap().unwrap_err().contains("timed out"));
    peer.await.unwrap();
}

#[test]
fn bell_identity_ignores_bed_clear_and_distinguishes_repeated_jobs() {
    let first = json!({"job_id":"one","ended_at":"2026-01-01T00:00:00Z","outcome":"done"});
    let second = json!({"job_id":"one","ended_at":"2026-01-01T00:01:00Z","outcome":"done"});
    let keys = ending_keys(&[first.clone(), json!({"outcome":"bed_clear"})]);
    assert_eq!(keys.len(), 1);
    assert_eq!(keys, ending_keys(&[first]));
    assert_ne!(keys, ending_keys(&[second]));
}
