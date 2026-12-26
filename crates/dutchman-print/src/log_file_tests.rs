use super::*;
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;

const WAIT: Duration = Duration::from_secs(30);

fn eventually(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < WAIT, "Timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A drive that waits for a permit before each write; a closed permit channel never blocks.
struct Slow {
    entered: Sender<()>,
    permits: Receiver<()>,
    saved: Arc<Mutex<String>>,
}
impl Target for Slow {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
    fn append(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if !bytes.is_empty() {
            let _ = self.entered.send(());
            let _ = self.permits.recv();
        }
        let text = std::str::from_utf8(bytes).unwrap();
        self.saved.lock().unwrap().push_str(text);
        Ok(())
    }
}

/// A drive that is full until `space` is set.
struct Full {
    space: Arc<std::sync::atomic::AtomicBool>,
    saved: Arc<Mutex<String>>,
}
impl Target for Full {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
    fn append(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if !self.space.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        let text = std::str::from_utf8(bytes).unwrap();
        self.saved.lock().unwrap().push_str(text);
        Ok(())
    }
}

fn file_target(dir: &Path, limit: u64) -> FileTarget {
    FileTarget {
        path: dir.join("print.log"),
        data: dir.join("data"),
        config: dir.join("config.toml"),
        limit,
    }
}

/// The messages in a log, after checking that each line starts with a UTC time.
fn messages(text: &str) -> Vec<String> {
    assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|line| {
            let (time, message) = line.split_once(' ').unwrap();
            let time = crate::history::parse_time(time).unwrap();
            assert!(time.offset().is_utc());
            message.to_owned()
        })
        .collect()
}

/// Stop is confirmed and sent through the real routes while the log's drive hangs and its
/// queue is full. A bed clearance, which also saves and logs, goes through as well.
#[tokio::test]
async fn stop_and_saves_go_out_while_the_log_drive_hangs() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt as _;
    async fn post(app: &axum::Router, path: &str, body: serde_json::Value) -> (u16, String) {
        let request = Request::post(path)
            .header("content-type", "application/json")
            .header(
                "Plugin-Confirmation",
                crate::new_job_id().unwrap().repeat(2),
            )
            .body(Body::from(body.to_string()))
            .unwrap();
        // The log's drive stays blocked for the whole test, so waiting for it would end here.
        let response = tokio::time::timeout(WAIT, app.clone().oneshot(request))
            .await
            .unwrap()
            .unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    let (entered, blocked) = channel();
    let (permit, permits) = channel();
    let saved = Arc::new(Mutex::new(String::new()));
    let slow = Slow {
        entered,
        permits,
        saved: saved.clone(),
    };
    let (log, opened) = LogFile::open(slow, Vec::new(), true).unwrap();
    assert!(opened.recv_timeout(WAIT).unwrap().unwrap().is_none());
    // The service's own messages go here, as with `serve --log-file`.
    assert!(ACTIVE.set(log).is_ok());
    record("first");
    blocked.recv_timeout(WAIT).unwrap();
    for _ in 0..QUEUE + 10 {
        record("filling the queue");
    }
    let log = ACTIVE.get().unwrap();
    assert!(log.counts.dropped.load(Ordering::SeqCst) >= 10);

    let config = toml::from_str("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\nexternal_job='Part'\n").unwrap();
    let clock = Arc::new(crate::simulated::SystemClock::default());
    let backend = Arc::new(crate::simulated::Simulated::new(config, clock).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::ServerConfig::default();
    settings.storage.data_dir = dir.path().into();
    settings.storage.min_free = 0;
    let app = crate::router(backend, settings);
    for (action, expected) in [("stop", 200), ("clear", 204)] {
        let (status, body) = post(
            &app,
            "/api/v1/confirmations",
            serde_json::json!({"action": action, "printer": "demo"}),
        )
        .await;
        assert_eq!(status, 201, "{action}: {body}");
        let challenge: serde_json::Value = serde_json::from_str(&body).unwrap();
        let (status, body) = post(
            &app,
            &format!("/api/v1/printers/demo/{action}"),
            serde_json::json!({"confirmation": challenge["id"]}),
        )
        .await;
        assert_eq!(status, expected, "{action}: {body}");
        if action == "stop" {
            let printer: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(printer["state"], "idle");
        }
    }
    assert!(dir.path().join("safety.json").exists());
    // The end of the program leaves a hanging drive too.
    let began = Instant::now();
    finish();
    assert!(began.elapsed() >= FINISH && began.elapsed() < WAIT);
    assert_eq!(*saved.lock().unwrap(), "", "The drive was not blocked");

    drop(permit);
    eventually("saved after the drive answers", || {
        saved.lock().unwrap().contains("messages were not saved.")
    });
    let messages = messages(&saved.lock().unwrap());
    assert_eq!(messages[0], "first");
}

#[test]
fn a_full_disk_drops_lines_and_says_how_many() {
    let space = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saved = Arc::new(Mutex::new(String::new()));
    let full = Full {
        space: space.clone(),
        saved: saved.clone(),
    };
    let (log, opened) = LogFile::open(full, Vec::new(), true).unwrap();
    let problem = opened.recv_timeout(WAIT).unwrap().unwrap().unwrap();
    assert_eq!(problem.kind(), std::io::ErrorKind::StorageFull);
    for _ in 0..3 {
        log.record("lost");
    }
    eventually("the lines are dropped", || {
        log.counts.pending.load(Ordering::SeqCst) == 0
    });
    space.store(true, Ordering::SeqCst);
    log.record("kept");
    log.drain(WAIT);
    let saved = messages(&saved.lock().unwrap());
    assert_eq!(saved, ["3 messages were not saved.", "kept"]);
}

#[test]
fn the_count_is_written_without_waiting_for_another_message() {
    let space = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saved = Arc::new(Mutex::new(String::new()));
    let full = Full {
        space: space.clone(),
        saved: saved.clone(),
    };
    let (log, _opened) = LogFile::open(full, Vec::new(), true).unwrap();
    log.record("lost");
    eventually("the line is dropped", || {
        log.counts.pending.load(Ordering::SeqCst) == 0
    });
    space.store(true, Ordering::SeqCst);
    eventually("the count is written", || !saved.lock().unwrap().is_empty());
    let saved = messages(&saved.lock().unwrap());
    assert_eq!(saved, ["1 message was not saved."]);
}

#[test]
fn a_removed_folder_and_a_replaced_file_lose_only_their_own_lines() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("logs");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("print.log");
    let (log, opened) = LogFile::open(file_target(&dir, LIMIT), Vec::new(), true).unwrap();
    assert!(opened.recv_timeout(WAIT).unwrap().unwrap().is_none());
    log.record("before");
    log.drain(WAIT);
    assert_eq!(
        messages(&std::fs::read_to_string(&path).unwrap()),
        ["before"]
    );

    std::fs::remove_dir_all(&dir).unwrap();
    log.record("lost with the folder");
    log.drain(WAIT);
    // A folder in the file's place cannot be written by any user, even root.
    std::fs::create_dir_all(&path).unwrap();
    log.record("lost to the folder");
    log.drain(WAIT);
    std::fs::remove_dir(&path).unwrap();
    log.record("after");
    log.drain(WAIT);
    // The two losses can be reported together or one by one, never left out.
    let saved = messages(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(saved, ["2 messages were not saved.", "after"]);
}

#[test]
fn the_file_is_replaced_at_its_limit_and_a_restart_appends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("print.log");
    let kept = older(&path);
    let limit = 200;
    for restart in 0..3 {
        let mut target = file_target(dir.path(), limit);
        assert!(target.append(&[]).is_ok());
        for line in 0..7 {
            target
                .append(stamped(&format!("restart {restart} line {line}")).as_bytes())
                .unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() <= limit);
        }
    }
    let names = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(names, 2);
    assert!(std::fs::metadata(&kept).unwrap().len() <= limit);
    let both = std::fs::read_to_string(&kept).unwrap() + &std::fs::read_to_string(&path).unwrap();
    let both = messages(&both);
    // Newest last, with none missing in between.
    let all: Vec<_> = (0..3)
        .flat_map(|restart| (0..7).map(move |line| format!("restart {restart} line {line}")))
        .collect();
    assert!(all.ends_with(&both), "{both:?}");
    assert!(both.len() > 4);

    // A line cut short by a power cut does not swallow the next one.
    std::fs::write(&path, "2026-01-01T00:00:00Z cut").unwrap();
    let mut target = file_target(dir.path(), limit);
    target.append(stamped("next").as_bytes()).unwrap();
    let saved = messages(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(saved, ["cut", "next"]);
}

#[test]
fn the_largest_write_fits_in_one_file() {
    let longest = stamped(&"x".repeat(LINE)).len();
    let notices = missed(u64::MAX).len() * 2;
    assert!(u64::try_from(longest * QUEUE + notices).unwrap() < LIMIT);
}

#[test]
fn every_kind_of_secret_is_hidden() {
    let text = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\n\
        url='http://url-user:url-word@url-host.example:81'\n\
        proxy='http://proxy-user:pr%40xy-word@proxy-host.example:82'\n\
        host='private-host'\nserial='SERIAL-0001'\naccess_code='4711'\n\
        cert_sha256='cert-value'\napi_key='api-key-value'\npassword='printer-word'\n\
        mainboard_id='board-0001'\n[[printers]]\nid='two'\nname='Two'\nmodel='Demo'\n\
        host='127.0.0.1'\npassword='abc'\n";
    // Only its values matter here; no one printer kind accepts all of these settings.
    let config: Config = toml::from_str(text).unwrap();
    let saved = Arc::new(Mutex::new(String::new()));
    let (entered, _blocked) = channel();
    let (_, permits) = channel();
    let slow = Slow {
        entered,
        permits,
        saved: saved.clone(),
    };
    let secrets = secrets(Some(&config), Some("service-word".into()));
    let (log, _opened) = LogFile::open(slow, secrets, true).unwrap();
    let hidden = [
        "url-word",
        "url-host.example",
        "pr%40xy-word",
        "pr@xy-word",
        "proxy-host.example",
        "private-host",
        "SERIAL-0001",
        "4711",
        "cert-value",
        "api-key-value",
        "printer-word",
        "board-0001",
        "service-word",
    ];
    for secret in hidden {
        log.record(&format!("a {secret} b"));
        log.record(&format!("key={secret}_x"));
    }
    // Too short to hide inside other words.
    log.record("abc and abcd");
    log.record("dutchman-print: listening on http://127.0.0.1:8730");
    // A long secret is hidden before the line is shortened, never cut in two.
    log.record(&format!("{}printer-word", "y".repeat(LINE - 4)));
    log.record("one\nline\u{1b}[31m");
    log.drain(WAIT);
    let saved = saved.lock().unwrap().clone();
    for (place, secret) in hidden.iter().enumerate() {
        assert!(!saved.contains(secret), "value {place} is in the log");
    }
    let saved = messages(&saved);
    assert_eq!(saved.len(), hidden.len() * 2 + 4);
    assert_eq!(saved[0], "a [redacted] b");
    let rest = &saved[hidden.len() * 2..];
    assert_eq!(rest[0], "[redacted] and abcd");
    assert_eq!(
        rest[1],
        "dutchman-print: listening on http://127.0.0.1:8730"
    );
    assert!(rest[2].ends_with("yyy[red") && rest[2].len() == LINE);
    assert_eq!(rest[3], "one line [31m");
}

#[test]
fn folders_and_prints_own_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let data = root.join("data");
    let config = root.join("config.toml");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(&config, "").unwrap();
    std::fs::create_dir(root.join("taken.1")).unwrap();
    let refused = |path: &Path, why: &str| {
        let err = check(path, &data, &config).unwrap_err();
        assert!(err.contains(why), "{}: {err}", path.display());
    };
    refused(Path::new(""), "no name");
    refused(root, "is a folder");
    refused(&root.join("new/"), "is a folder");
    refused(&root.join("taken"), "with .1 added");
    refused(&config, "config is there");
    for name in [
        "jobs.json",
        "safety.json",
        "serve.lock",
        "history.jsonl",
        "simulation-0.printers.json",
        "print.txt",
        "sub/print.log",
        "new/print.log",
        "sub/../jobs.json",
    ] {
        refused(&data.join(name), "its own files");
    }
    for path in [
        root.join("print.txt"),
        data.join("print.log"),
        data.join("PRINT.LOG"),
        root.join("absent/print.txt"),
        root.join("database/print.txt"),
    ] {
        assert_eq!(check(&path, &data, &config), Ok(()), "{}", path.display());
    }
    std::fs::write(data.join("print.log"), "kept\n").unwrap();
    assert_eq!(check(&data.join("print.log"), &data, &config), Ok(()));
}

#[cfg(unix)]
#[test]
fn links_and_pipes_are_refused_and_the_file_is_private() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let data = root.join("data");
    let config = root.join("config.toml");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(root.join("real"), "keep").unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    symlink(root.join("absent"), root.join("dangling")).unwrap();
    symlink(&data, root.join("alias")).unwrap();
    for name in ["link", "dangling"] {
        let path = root.join(name);
        let err = check(&path, &data, &config).unwrap_err();
        assert!(err.contains("is a link"), "{err}");
        // A link that appears later is not followed either.
        assert!(open(&path).is_err());
    }
    assert_eq!(std::fs::read(root.join("real")).unwrap(), b"keep");
    assert!(!root.join("absent").exists());
    let err = check(&root.join("alias/jobs.json"), &data, &config).unwrap_err();
    assert!(err.contains("its own files"), "{err}");
    let err = check(&root.join("gone/../data/jobs.json"), &data, &config).unwrap_err();
    assert!(err.contains("without \"..\""), "{err}");
    let err = check(Path::new("/dev/null"), &data, &config).unwrap_err();
    assert!(err.contains("not a regular file"), "{err}");
    assert!(open(Path::new("/dev/null")).is_err());

    let mut target = file_target(root, LIMIT);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    target.append(b"new\n").unwrap();
    assert_eq!(mode(&target.path), 0o600);
    std::fs::set_permissions(&target.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    target.append(b"old\n").unwrap();
    assert_eq!(mode(&target.path), 0o600);
}
