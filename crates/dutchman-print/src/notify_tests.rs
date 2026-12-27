//! Announcing with fake programs. No printer or network host is contacted.
use super::*;

const COMMON: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Synthetic'\n[[printers]]\nid='shelf'\nname='Shelf'\nmodel='Synthetic'\n";

fn config(notify: &str) -> Result<crate::config::Config, String> {
    crate::config::Config::from_text(&format!("{COMMON}{notify}"), None)
}

#[test]
fn shutdown_does_not_wait_for_a_start_that_hangs() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let start = detached(move || blocked.recv_timeout(Duration::from_secs(60)).is_ok());
        assert!(tokio::time::timeout(Duration::from_millis(10), start)
            .await
            .is_err());
    });
    let began = std::time::Instant::now();
    drop(runtime);
    assert!(began.elapsed() < Duration::from_secs(30));
    drop(release);
}

#[test]
fn off_unless_configured_and_defaults() {
    assert!(Settings::from_config(&config("").unwrap()).is_none());
    // Joined with the test folder so that the path is absolute on every system.
    let program = std::env::temp_dir().join("program");
    let text = format!("[notify]\ncommand=['{}']\n", program.display());
    let settings = Settings::from_config(&config(&text).unwrap()).unwrap();
    assert_eq!(settings.config.events, EVENTS);
    assert_eq!(settings.config.timeout_seconds, 10);
    assert_eq!(settings.printers["bench"], "Bench");
}

#[test]
fn config_mistakes_are_named_without_values() {
    let program = std::env::temp_dir().join("private-value");
    let command = format!("command=['{}', 'private-value']", program.display());
    let many = format!(
        "command=[{}]",
        format!("'{}',", program.display()).repeat(33)
    );
    for (notify, expected) in [
        ("notify=[]".into(), "notify must be one table"),
        ("[notify]\n".into(), "[notify] has no command"),
        (
            "[notify]\ncommand='private-value'".into(),
            "notify.command has the wrong type",
        ),
        (
            "[notify]\ncommand=['private-value', 1]".into(),
            "notify.command has the wrong type",
        ),
        ("[notify]\ncommand=[]".into(), "notify.command is empty"),
        ("[notify]\ncommand=['private-value']".into(), "full path"),
        (format!("[notify]\n{many}"), "at most 32"),
        (
            format!(
                "[notify]\ncommand=['{}', \"private-value\\u0000\"]",
                program.display()
            ),
            "NUL",
        ),
        (
            format!("[notify]\n{command}\nevents='done'"),
            "notify.events has the wrong type",
        ),
        (
            format!("[notify]\n{command}\nevents=[]"),
            "notify.events is empty",
        ),
        (
            format!("[notify]\n{command}\nevents=['private-value']"),
            "unsupported event",
        ),
        (
            format!("[notify]\n{command}\nevents=['done','done']"),
            "twice",
        ),
        (
            format!("[notify]\n{command}\ntimeout_seconds=0"),
            "between 1 and 300",
        ),
        (
            format!("[notify]\n{command}\ntimeout_seconds=301"),
            "between 1 and 300",
        ),
        (
            format!("[notify]\n{command}\ntimeout_seconds=-1"),
            "between 1 and 300",
        ),
        (
            format!("[notify]\n{command}\ntimeout_seconds='1'"),
            "between 1 and 300",
        ),
        (
            format!("[notify]\n{command}\nprivate-value=1"),
            "unknown setting",
        ),
    ] {
        // A key before the first table belongs to the document, not to a printer.
        let text = if notify.starts_with("notify") {
            format!("{notify}\n{COMMON}")
        } else {
            format!("{COMMON}{notify}")
        };
        let message = crate::config::Config::from_text(&text, None)
            .err()
            .unwrap_or_else(|| panic!("accepted {notify}"));
        assert!(message.contains(expected), "{notify}: {message}");
        assert!(!message.contains("private-value"), "{message}");
    }
}

fn record(id: &str, outcome: &str, ended_at: String) -> Record {
    Record {
        statistics: Default::default(),
        progress: None,
        cost: None,
        who: None,
        printer: "bench".into(),
        printer_kind: "simulated".into(),
        job_id: Some(id.into()),
        job_name: Some(format!("Part {id}")),
        file_name: Some("secret-file.gcode".into()),
        file_size: Some(1),
        source: Some("secret-source.3mf".into()),
        outcome: outcome.into(),
        started_at: Some("2026-01-01T00:00:00Z".into()),
        ended_at,
        duration_seconds: None,
        estimate: None,
    }
}

fn settings(command: Vec<String>, timeout_seconds: u64) -> Settings {
    Settings {
        messages: Vec::new(),
        config: Config {
            command,
            events: every_event(),
            timeout_seconds,
        },
        printers: [("bench", "Bench"), ("shelf", "Shelf")]
            .map(|(id, name)| (id.into(), name.into()))
            .into(),
    }
}

fn report(id: &str, state: PrinterState) -> Printer {
    let mut printer = crate::backend::coverage_tests::printer();
    printer.id = id.into();
    printer.state = state;
    printer.job_name = Some("/private/folder/part.gcode".into());
    printer
}

fn waiting(notifier: &Notifier) -> Vec<Event> {
    let progress = notifier.progress();
    let queues = progress.queues.values();
    queues.flat_map(|q| q.events.iter().cloned()).collect()
}

#[test]
fn attention_fires_on_the_change_only() {
    let root = tempfile::tempdir().unwrap();
    let notifier = Notifier::new(settings(vec!["unused".into()], 10), root.path().into());
    let look = |state| notifier.take_reports(&[report("bench", state)]);
    // Already waiting when the service first looks: not a change.
    assert!(look(PrinterState::Attention));
    assert!(!look(PrinterState::Attention));
    assert!(waiting(&notifier).is_empty());
    assert!(look(PrinterState::Printing));
    assert!(look(PrinterState::Attention));
    // Neither another poll, an offline gap, nor the other fault state is a new change.
    for state in [
        PrinterState::Attention,
        PrinterState::Offline,
        PrinterState::Attention,
        PrinterState::Error,
    ] {
        assert!(!look(state));
    }
    let events = waiting(&notifier);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, "attention");
    assert_eq!(events[0].outcome, "attention");
    assert_eq!(events[0].job_name.as_deref(), Some("part.gcode"));
    assert!(look(PrinterState::Idle));
    assert!(look(PrinterState::Error));
    assert_eq!(waiting(&notifier).len(), 2);
    assert!(!notifier.take_reports(&[report("unknown", PrinterState::Error)]));
}

#[test]
fn a_cancel_rewritten_as_a_stop_keeps_the_position() {
    let at = "2026-01-02T00:00:00Z";
    let cancelled = record("a", "cancelled", at.into());
    let seen = Seen {
        key: key(&cancelled),
        at: at.into(),
    };
    // Another print ended within the same second.
    let records = [
        record("a", "stopped", at.into()),
        record("b", "done", at.into()),
    ];
    let new = after(&records, &seen);
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].job_id.as_deref(), Some("b"));
}

#[test]
fn records_after_the_saved_position() {
    let at = |second: u32| format!("2026-01-01T00:00:{second:02}Z");
    let records = [
        record("a", "done", at(1)),
        record("b", "done", at(3)),
        // Written later although it ended earlier.
        record("c", "done", at(2)),
    ];
    let ids = |seen: &Seen| -> Vec<String> {
        let new = after(&records, seen);
        new.iter().map(|r| r.job_id.clone().unwrap()).collect()
    };
    let seen = |record: &Record| Seen {
        key: key(record),
        at: record.ended_at.clone(),
    };
    assert_eq!(ids(&seen(&records[1])), ["c"]);
    assert!(ids(&seen(&records[2])).is_empty());
    // The record itself is gone, so time decides.
    assert_eq!(ids(&seen(&record("gone", "done", at(2)))), ["b"]);
    assert!(ids(&Seen {
        key: String::new(),
        at: "damaged".into()
    })
    .is_empty());
}

#[test]
fn outcomes_become_events() {
    let ended = |outcome: &str| classify(&record("a", outcome, history::now()));
    assert_eq!(ended("done"), Some(("done", "done")));
    assert_eq!(ended("failed"), Some(("failed", "failed")));
    assert_eq!(ended("stopped"), Some(("stopped", "stopped")));
    assert_eq!(ended("cancelled"), Some(("stopped", "cancelled")));
    assert_eq!(ended("ended"), Some(("attention", "ended")));
    assert_eq!(
        ended("unresolved_after_restart"),
        Some(("attention", "unresolved_after_restart"))
    );
    assert_eq!(ended("bed_clear"), None);
    let mut never_started = record("a", "cancelled", history::now());
    never_started.started_at = None;
    assert_eq!(classify(&never_started), None);
}

#[test]
fn a_full_queue_drops_the_oldest_and_logs_once() {
    let root = tempfile::tempdir().unwrap();
    let notifier = Notifier::new(settings(vec!["unused".into()], 10), root.path().into());
    let records: Vec<_> = (0..QUEUE + 5)
        .map(|n| record(&n.to_string(), "done", history::now()))
        .collect();
    assert!(notifier.take_records(&records));
    assert!(!notifier.take_records(&records));
    let events = waiting(&notifier);
    assert_eq!(events.len(), QUEUE);
    assert_eq!(events[0].job_name.as_deref(), Some("Part 5"));
    let logged = notifier.logged.lock().unwrap();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].starts_with("Too many notifications"));
}

#[cfg(unix)]
mod programs {
    use super::*;
    use crate::simulated::{Simulated, SystemClock};

    const TICK: Duration = Duration::from_millis(20);
    /// Appends its input to the file named by its first argument.
    const APPEND: &str = "#!/bin/sh\ncat >> \"$1\"\n";
    /// Starts a child, says it is ready and never finishes.
    const HANG: &str = "#!/bin/sh\n(sleep 4; printf leaked > \"$1.leaked\") &\nprintf ready >> \"$1\"\nwait\nsleep 60\n";

    /// Written by a child process, so no other test thread holds it open when it is run.
    fn program(root: &Path, text: &str) -> (Vec<String>, PathBuf) {
        use std::io::Write as _;
        let (script, out) = (root.join("program"), root.join("out"));
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
            .arg(&script)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = writer.stdin.take().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        drop(stdin);
        assert!(writer.wait().unwrap().success());
        let command = [&script, &out].map(|path| path.to_str().unwrap().to_owned());
        (command.to_vec(), out)
    }

    fn backend() -> Arc<Simulated> {
        let config = config("").unwrap();
        Arc::new(Simulated::new(config, Arc::new(SystemClock::default())).unwrap())
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    fn lines(out: &Path) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(out).unwrap_or_default();
        let complete = text.rfind('\n').map_or("", |end| &text[..end]);
        let parse = |line| serde_json::from_str(line).unwrap();
        complete.lines().map(parse).collect()
    }

    /// Long enough for several looks at the journal.
    async fn settle() {
        tokio::time::sleep(TICK * 15).await;
    }

    async fn position_saved(root: &Path) {
        let path = root.join(FILE);
        until("notify.json", || path.exists()).await;
    }

    #[tokio::test]
    async fn each_end_is_announced_once_and_not_repeated_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, APPEND);
        let old = record("old", "done", "2020-01-01T00:00:00Z".into());
        history::append(root, &old).await.unwrap();
        let first: Arc<dyn Backend> = backend();
        start(settings(command.clone(), 10), root.into(), &first, TICK);
        for (id, outcome) in [
            ("a", "done"),
            ("b", "failed"),
            ("c", "bed_clear"),
            ("d", "stopped"),
        ] {
            let ended = record(id, outcome, history::now());
            history::append(root, &ended).await.unwrap();
        }
        until("three events", || lines(&out).len() >= 3).await;
        settle().await;
        let seen = lines(&out);
        let events: Vec<_> = seen.iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["done", "failed", "stopped"]);
        let fields: Vec<_> = seen[0].as_object().unwrap().keys().cloned().collect();
        let mut expected = [
            "event",
            "printer_id",
            "printer_name",
            "job_name",
            "outcome",
            "time",
        ];
        expected.sort_unstable();
        let mut fields = fields;
        fields.sort_unstable();
        assert_eq!(fields, expected);
        assert_eq!(seen[0]["printer_id"], "bench");
        assert_eq!(seen[0]["printer_name"], "Bench");
        assert_eq!(seen[0]["job_name"], "Part a");
        assert!(!std::fs::read_to_string(&out).unwrap().contains("secret"));

        // Ends while the service is down, then the service starts twice.
        drop(first);
        settle().await;
        let ended = record("while-down", "done", history::now());
        history::append(root, &ended).await.unwrap();
        for _ in 0..2 {
            let next: Arc<dyn Backend> = backend();
            start(settings(command.clone(), 10), root.into(), &next, TICK);
            until("the missed event", || lines(&out).len() >= 4).await;
            settle().await;
            assert_eq!(lines(&out).len(), 4);
            assert_eq!(lines(&out)[3]["job_name"], "Part while-down");
            drop(next);
            settle().await;
        }
    }

    #[tokio::test]
    async fn a_failed_journal_read_is_tried_again_while_the_file_is_unchanged() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, APPEND);
        let backend: Arc<dyn Backend> = backend();
        let notifier = start(settings(command, 10), root.into(), &backend, TICK);
        position_saved(root).await;
        // The journal appears unreadable, then only its permissions change.
        let other = tempfile::tempdir().unwrap();
        let ended = record("new", "done", history::now());
        history::append(other.path(), &ended).await.unwrap();
        let ready = other.path().join("history.jsonl");
        std::fs::set_permissions(&ready, std::fs::Permissions::from_mode(0o0)).unwrap();
        let journal = root.join("history.jsonl");
        std::fs::rename(&ready, &journal).unwrap();
        until("the failed read", || {
            !notifier.logged.lock().unwrap().is_empty()
        })
        .await;
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
        until("the event", || lines(&out).len() == 1).await;
        assert_eq!(lines(&out)[0]["job_name"], "Part new");
    }

    #[tokio::test]
    async fn waiting_events_and_attention_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, APPEND);
        let before = Notifier::new(settings(command.clone(), 10), root.into());
        before.take_records(&[record("waiting", "done", history::now())]);
        before.take_reports(&[report("bench", PrinterState::Attention)]);
        before.save().await;
        let after = Arc::new(Notifier::new(settings(command, 10), root.into()));
        after.restore().await;
        until("the waiting event", || lines(&out).len() == 1).await;
        assert_eq!(lines(&out)[0]["job_name"], "Part waiting");
        assert!(!after.take_reports(&[report("bench", PrinterState::Attention)]));
        until("an empty queue", || waiting(&after).is_empty()).await;
    }

    #[tokio::test]
    async fn a_damaged_position_starts_from_now() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, APPEND);
        let old = record("old", "done", "2020-01-01T00:00:00Z".into());
        history::append(root, &old).await.unwrap();
        std::fs::write(root.join(FILE), b"{\"seen\":").unwrap();
        let backend: Arc<dyn Backend> = backend();
        let notifier = start(settings(command, 10), root.into(), &backend, TICK);
        let ended = record("new", "done", history::now());
        history::append(root, &ended).await.unwrap();
        until("the new event", || lines(&out).len() == 1).await;
        settle().await;
        assert_eq!(lines(&out).len(), 1);
        assert_eq!(lines(&out)[0]["job_name"], "Part new");
        assert_eq!(notifier.logged.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_missing_or_failing_program_only_logs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let missing = root.join("missing").to_str().unwrap().to_owned();
        let notifier = Notifier::new(settings(vec![missing.clone()], 10), root.into());
        notifier.take_records(&[record("a", "done", history::now())]);
        notifier.work("bench").await;
        let logged = notifier.logged.lock().unwrap().clone();
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(logged[0].starts_with("Cannot run the notification program"));
        assert!(!logged[0].contains(&missing));

        // It neither reads its input nor succeeds.
        let (command, _) = program(root, "#!/bin/sh\nexit 3\n");
        let notifier = Notifier::new(settings(command, 10), root.into());
        notifier.take_records(&[record("a", "done", history::now())]);
        notifier.work("bench").await;
        let logged = notifier.logged.lock().unwrap().clone();
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(logged[0].starts_with("The notification program failed"));
    }

    #[tokio::test]
    async fn a_hanging_program_is_ended_with_its_children() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, HANG);
        let notifier = Arc::new(Notifier::new(settings(command, 1), root.into()));
        let mut other = record("c", "done", history::now());
        other.printer = "shelf".into();
        notifier.take_records(&[
            record("a", "done", history::now()),
            record("b", "done", history::now()),
            other,
        ]);
        notifier.run_waiting();
        let ready = || std::fs::read_to_string(&out).unwrap_or_default().len() / "ready".len();
        // One at a time on a printer, while the other printer's program also runs.
        until("both printers", || ready() == 2).await;
        until("the second event", || ready() == 3).await;
        until("three ends", || notifier.logged.lock().unwrap().len() == 3).await;
        for message in notifier.logged.lock().unwrap().iter() {
            assert!(message.contains("notify.timeout_seconds (1)"), "{message}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!root.join("out.leaked").exists());
    }

    #[tokio::test]
    async fn names_stay_data() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(
            root,
            "#!/bin/sh\nprintf '%s ' \"$#\" > \"$1.args\"\nenv > \"$1.env\"\ncat >> \"$1\"\n",
        );
        let hostile = "x\n\"; touch owned; $(touch owned) `touch owned`\u{1b}[2J\u{0}";
        let mut settings = settings(command, 10);
        settings.printers.insert("bench".into(), hostile.into());
        let notifier = Notifier::new(settings, root.into());
        let mut ended = record("a", "done", history::now());
        ended.job_name = Some(hostile.into());
        notifier.take_records(&[ended]);
        notifier.work("bench").await;
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(!text.trim_end().contains(char::is_control), "{text:?}");
        assert_eq!(lines(&out)[0]["printer_name"], hostile);
        let job = lines(&out)[0]["job_name"].as_str().unwrap().to_owned();
        assert!(job.starts_with("x\"; touch owned;"), "{job:?}");
        assert!(!job.contains(char::is_control));
        assert_eq!(
            std::fs::read_to_string(root.join("out.args")).unwrap(),
            "1 "
        );
        let environment = std::fs::read_to_string(root.join("out.env")).unwrap();
        assert!(!environment.contains("touch owned"));
        assert!(!environment.contains("DUTCHMAN_PRINT_"));
        assert!(!root.join("owned").exists());
    }

    #[tokio::test]
    async fn stop_and_shutdown_do_not_wait_for_a_hanging_program() {
        use crate::backend::{JobState, Options};
        use tower::ServiceExt as _;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (command, out) = program(root, HANG);
        let inner = backend();
        let mut service = crate::ServerConfig {
            clearance_interval: Duration::from_secs(2),
            notify: Some(settings(command, 60)),
            ..Default::default()
        };
        service.storage.data_dir = root.into();
        let (app, safety) = crate::router_with_shutdown(inner.clone(), service);
        // The first request loads the saved state before any job is prepared.
        let request = axum::http::Request::builder()
            .uri("/api/v1/printers")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        position_saved(root).await;

        let part = root.join("part.3mf");
        std::fs::write(&part, b"synthetic").unwrap();
        let (first, second) = ("a".repeat(32), "b".repeat(32));
        for id in [&first, &second] {
            let options = Options::default();
            safety.prepare(id, &part, "bench", options).await.unwrap();
            safety.clear("bench").await.unwrap();
            safety.start(id).await.unwrap();
            if id == &first {
                inner.history_finish(id, JobState::Done);
                until("the program", || out.exists()).await;
            }
        }
        let limit = Duration::from_secs(2);
        tokio::time::timeout(limit, safety.stop("bench", &second, "part.3mf", None))
            .await
            .expect("Stop waited for the program")
            .unwrap();
        assert_eq!(
            safety.job(&second).await.unwrap().state,
            JobState::Cancelled
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shutdown = crate::service::serve_until(listener, app, safety.as_ref(), async {});
        tokio::time::timeout(limit, shutdown)
            .await
            .expect("shutdown waited for the program")
            .unwrap();
        // It was still running all along: only one program was ever started.
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "ready");
    }
}
