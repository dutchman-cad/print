use super::*;
use crate::backend::{Backend, JobState, Options};
use crate::simulated::{Clock, Simulated};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;
use tower::ServiceExt as _;

fn private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[derive(Default)]
struct SummaryHook {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
type HookSlot = std::sync::Mutex<Option<(std::path::PathBuf, Arc<SummaryHook>)>>;
static SUMMARY_HOOK: std::sync::OnceLock<HookSlot> = std::sync::OnceLock::new();
pub(super) async fn summary_checkpoint(root: &Path) {
    let hook = SUMMARY_HOOK
        .get_or_init(HookSlot::default)
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(path, _)| path == root)
        .map(|(_, hook)| hook.clone());
    if let Some(hook) = hook {
        hook.entered.notify_one();
        hook.release.notified().await;
    }
}

#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
fn backend(clock: Arc<TestClock>) -> Arc<Simulated> {
    Arc::new(Simulated::new(toml::from_str("[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Example'\nfilament_profile='PLA'\n").unwrap(), clock).unwrap())
}
fn record(n: usize) -> Record {
    serde_json::from_value(serde_json::json!({
        "printer":"bench", "printer_kind":"simulated", "job_id":format!("{n:032x}"),
        "job_name":"Part", "file_name":"part.3mf", "outcome":"done",
        "started_at":"2026-10-01T00:00:00Z", "ended_at":format!("2026-10-{:02}T01:00:00Z", 1 + n % 28)
    })).unwrap()
}
fn judgment(verdict: Verdict, count: Option<u32>, reason: Option<Reason>) -> Judgment {
    Judgment {
        verdict,
        count,
        reason,
        note: None,
    }
}
async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    value: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(if value.is_null() {
                    String::new()
                } else {
                    value.to_string()
                }))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::json!(String::from_utf8_lossy(&bytes))),
    )
}

#[tokio::test]
async fn four_finished_prints_corrected_answer_restart_and_damaged_tail() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(TestClock::default());
    let inner = backend(clock.clone());
    let safety = crate::safety::Safety::new(inner.clone()).with_history(root.into());
    let path = root.join("part.3mf");
    std::fs::write(&path, b"test part").unwrap();
    for n in 0..4 {
        let id = format!("{n:032x}");
        safety
            .prepare(&id, &path, "bench", Options::default())
            .await
            .unwrap();
        safety.clear("bench").await.unwrap();
        safety.start(&id).await.unwrap();
        clock.0.fetch_add(7200, Ordering::SeqCst);
        assert_eq!(safety.job(&id).await.unwrap().state, JobState::Done);
        safety.flush_history().await;
        context::save(
            root,
            context::Context {
                prepared_at: None,
                job_id: id,
                pieces: Some(4),
                filament_preset: Some("PLA".into()),
            },
        )
        .await
        .unwrap();
    }
    let before = std::fs::read(root.join("history.jsonl")).unwrap();
    let config = || {
        let mut config = crate::ServerConfig::default();
        config.storage.data_dir = root.into();
        config
    };
    let app = crate::router(inner.clone(), config());
    for (n, body) in [
        (0, serde_json::json!({"verdict":"good"})),
        (
            1,
            serde_json::json!({"verdict":"bad","count":1,"reason":"warped","note":"One corner lifted"}),
        ),
        (
            1,
            serde_json::json!({"verdict":"good","note":"Checked the measurements again"}),
        ),
        (
            2,
            serde_json::json!({"verdict":"bad","count":2,"reason":"layer_shift"}),
        ),
    ] {
        let (status, _) = request(
            app.clone(),
            "POST",
            &format!("/api/v1/results/{n:032x}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    assert_eq!(std::fs::read(root.join("history.jsonl")).unwrap(), before);
    assert!(!root.join("queue.json").exists());
    for damaged in [false, true] {
        if damaged {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(root.join("results.jsonl"))
                .unwrap()
                .write_all(b"{\"broken\":")
                .unwrap();
        }
        // New service and new result readers: no in-memory answer cache survives.
        let restarted = crate::router(backend(Arc::new(TestClock::default())), config());
        let (status, list) = request(
            restarted.clone(),
            "GET",
            "/api/v1/results?printer=bench&limit=10",
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["prints"].as_array().unwrap().len(), 1);
        assert_eq!(list["prints"][0]["job_id"], format!("{:032x}", 3));
        assert_eq!(list.get("warning").is_some(), damaged);
        let (_, shown) = request(
            restarted.clone(),
            "GET",
            &format!("/api/v1/results/{:032x}", 1),
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(shown["answers"].as_array().unwrap().len(), 2);
        assert_eq!(shown["answers"][0]["verdict"], "bad");
        assert_eq!(shown["answers"][1]["verdict"], "good");
        let (status, summary) = request(
            restarted.clone(),
            "GET",
            "/api/v1/results/summary",
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for totals in [
            &summary["total"],
            &summary["printers"]["bench"],
            &summary["filament_presets"]["PLA"],
            &summary["files"]["part.3mf"],
        ] {
            assert_eq!(totals["answered"], 3);
            assert_eq!(totals["unanswered"], 1);
            assert_eq!(totals["good_pieces"], 10);
            assert_eq!(totals["bad_pieces"], 2);
            assert_eq!(totals["reasons"], serde_json::json!({"layer_shift":1}));
        }
        let (_, history) = request(
            restarted.clone(),
            "GET",
            "/api/v1/history?outcome=done",
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(
            history
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r.get("result").is_some())
                .count(),
            3
        );
        let row = history
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_id"] == format!("{:032x}", 1))
            .unwrap();
        assert_eq!(row["outcome"], "done");
        assert_eq!(row["result"]["verdict"], "good");
        // The farm page gets these exact history replies and displays the additive result.
        let response = restarted
            .oneshot(
                Request::builder()
                    .uri("/farm.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let js = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&js).contains("record.result"));
    }
    let recovered = save(
        root,
        &format!("{:032x}", 3),
        judgment(Verdict::Good, None, None),
    )
    .await
    .unwrap();
    assert_eq!(recovered.judgment.count, Some(4));
    let results = load(root).await.unwrap();
    assert_eq!(results.answers.len(), 5);
    assert!(results.warning.is_none());
    assert_eq!(
        std::fs::read(root.join("results.jsonl.damaged")).unwrap(),
        b"{\"broken\":"
    );
    assert_eq!(std::fs::read(root.join("history.jsonl")).unwrap(), before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(root.join("results.jsonl"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn validation_execution_identity_and_unchanged_history_exports() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = record(0);
    crate::history::append(dir.path(), &r).await.unwrap();
    let rows = decorate(dir.path(), vec![r.clone()]).await;
    assert_eq!(csv(&rows), crate::history::csv(&[r.clone()]));
    assert_eq!(
        serde_json::to_value(&rows[0]).unwrap(),
        serde_json::to_value(&r).unwrap()
    );
    assert!(
        save(dir.path(), "missing", judgment(Verdict::Good, None, None))
            .await
            .is_err()
    );
    context::save(
        dir.path(),
        context::Context {
            prepared_at: None,
            job_id: r.job_id.clone().unwrap(),
            pieces: Some(4),
            filament_preset: None,
        },
    )
    .await
    .unwrap();
    assert!(save(
        dir.path(),
        r.job_id.as_ref().unwrap(),
        judgment(Verdict::Bad, Some(5), None)
    )
    .await
    .is_err());
    assert!(judgment(Verdict::Good, Some(3), None)
        .validate(Some(4))
        .is_err());
    assert!(judgment(Verdict::Bad, Some(4), None)
        .validate(Some(4))
        .is_err());
    assert!(judgment(Verdict::Good, None, Some(Reason::Warped))
        .validate(None)
        .is_err());
    for note in [
        "x".repeat(1025),
        "tab\ttext".into(),
        "line\ntext".into(),
        "hidden\u{7f}".into(),
    ] {
        let mut j = judgment(Verdict::Bad, None, None);
        j.note = Some(note);
        assert!(j.validate(None).is_err());
    }
    let id = r.job_id.clone().unwrap();
    let a = save(
        dir.path(),
        &id,
        judgment(Verdict::Bad, Some(2), Some(Reason::Warped)),
    )
    .await
    .unwrap();
    let results = load(dir.path()).await.unwrap();
    assert_eq!(results.newest(&r).unwrap().text(), a.text());
    for field in ["printer", "job", "start"] {
        let mut different = r.clone();
        match field {
            "printer" => different.printer = "another".into(),
            "job" => different.job_id = Some("another".into()),
            _ => different.started_at = Some("2026-10-01T00:00:01Z".into()),
        }
        assert!(results.newest(&different).is_none());
    }
    let rows = decorate(dir.path(), vec![r.clone()]).await;
    assert!(csv(&rows).starts_with(&crate::history::csv(&[]).replace("\r\n", ",result\r\n")));
    assert!(csv(&rows).contains("warped"));
    for outcome in ["ended", "unresolved_after_restart", "bed_clear", "printing"] {
        r.outcome = outcome.into();
        assert!(!ended(&r));
    }
    r.outcome = "stopped".into();
    assert!(ended(&r));
    r.started_at = None;
    assert!(!ended(&r));
    for (n, outcome) in [(10, "ended"), (11, "unresolved_after_restart")] {
        let mut unresolved = record(n);
        unresolved.outcome = outcome.into();
        crate::history::append(dir.path(), &unresolved)
            .await
            .unwrap();
        assert!(save(
            dir.path(),
            unresolved.job_id.as_ref().unwrap(),
            judgment(Verdict::Good, None, None)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("unresolved"));
    }
}

#[tokio::test]
async fn result_routes_require_login_origin_json_body_and_valid_filters() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::ServerConfig::default();
    config.storage.data_dir = dir.path().into();
    config.login = Some(("user".into(), "secret".into()));
    let app = crate::router(backend(Arc::new(TestClock::default())), config);
    for (method, uri) in [
        ("GET", "/api/v1/results"),
        ("GET", "/api/v1/results/summary"),
        ("GET", "/api/v1/results/abc"),
        ("POST", "/api/v1/results/abc"),
    ] {
        let (status, _) = request(
            app.clone(),
            method,
            uri,
            serde_json::json!({"verdict":"good"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    for (origin, kind, body, expected) in [
        (
            Some("http://other.example"),
            "application/json",
            "{\"verdict\":\"good\"}".into(),
            StatusCode::FORBIDDEN,
        ),
        (
            None,
            "application/x-www-form-urlencoded",
            "verdict=good".into(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            None,
            "application/json",
            " ".repeat(4097),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            None,
            "application/json",
            "{\"verdict\":\"good\",\"typo\":true}".into(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            None,
            "application/json",
            "{\"verdict\":\"unknown\"}".into(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/v1/results/abc")
            .header("authorization", "Basic dXNlcjpzZWNyZXQ=")
            .header("content-type", kind);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        assert_eq!(
            app.clone()
                .oneshot(request.body(Body::from(body)).unwrap())
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    for query in ["limit=0", "limit=10001", "since=yesterday", "typo=1"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/results?{query}"))
                    .header("authorization", "Basic dXNlcjpzZWNyZXQ=")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_client_error());
    }
}

#[tokio::test]
async fn damaged_full_or_busy_results_never_block_stop_cancel_or_history_saves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let inner = backend(Arc::new(TestClock::default()));
    let safety = crate::safety::Safety::new(inner).with_history(root.into());
    let path = root.join("part.3mf");
    std::fs::write(&path, b"test part").unwrap();
    let held = store::lock(root, "results.lock").unwrap();
    std::fs::write(root.join("results.jsonl"), b"broken\n").unwrap();
    private(&root.join("results.jsonl"));
    tokio::time::timeout(Duration::from_secs(3), async {
        for (id, stop) in [("stop", true), ("cancel", false)] {
            safety
                .prepare(id, &path, "bench", Options::default())
                .await
                .unwrap();
            safety.clear("bench").await.unwrap();
            safety.start(id).await.unwrap();
            if stop {
                safety.stop("bench", id, "part.3mf", None).await.unwrap();
            } else {
                safety.cancel(id).await.unwrap();
            }
        }
        safety.flush_history().await;
        assert!(
            crate::history::query(root, &crate::history::Filter::default())
                .await
                .unwrap()
                .len()
                >= 4
        );
    })
    .await
    .unwrap();
    drop(held);
    assert!(load(root).await.unwrap().warning.is_some());
    let file = std::fs::File::create(root.join("results.jsonl")).unwrap();
    file.set_len(store::MAX_BYTES + 1).unwrap();
    assert!(load(root).await.is_err());
    let records = crate::history::query(root, &crate::history::Filter::default())
        .await
        .unwrap();
    assert!(decorate(root, records)
        .await
        .iter()
        .all(|r| r.result.is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fifty_thousand_history_and_ten_thousand_results_are_bounded_and_lock_free() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut history =
        std::io::BufWriter::new(std::fs::File::create(root.join("history.jsonl")).unwrap());
    let mut answers =
        std::io::BufWriter::new(std::fs::File::create(root.join("results.jsonl")).unwrap());
    for n in 0..50_000 {
        let r = record(n);
        serde_json::to_writer(&mut history, &r).unwrap();
        history.write_all(b"\n").unwrap();
        if n < 10_000 {
            let a = Answer {
                printer: r.printer,
                job_id: r.job_id.unwrap(),
                started_at: r.started_at.unwrap(),
                recorded_at: r.ended_at,
                judgment: SavedJudgment {
                    verdict: Verdict::Good,
                    count: Some(4),
                    reason: None,
                    note: None,
                },
                pieces: Some(4),
                filament_preset: Some("PLA".into()),
            };
            serde_json::to_writer(&mut answers, &a).unwrap();
            answers.write_all(b"\n").unwrap();
        }
    }
    history.flush().unwrap();
    answers.flush().unwrap();
    private(&root.join("results.jsonl"));
    // Pause after the large snapshot has been parsed, proving the live operations
    // below overlap the summary rather than just winning a scheduling race.
    let hook = Arc::new(SummaryHook::default());
    *SUMMARY_HOOK.get_or_init(HookSlot::default).lock().unwrap() =
        Some((root.into(), hook.clone()));
    let history_lock = store::lock(root, "history.lock").unwrap();
    let result_lock = store::lock(root, "results.lock").unwrap();
    let summary_root = root.to_owned();
    let task = tokio::spawn(async move { super::summary(&summary_root, &Filter::default()).await });
    tokio::time::timeout(Duration::from_secs(8), async {
        hook.entered.notified().await;
        // Parsing never needed the history-write lock. Replace the oversized test
        // journal now that the summary owns its snapshot; normal history saves
        // still retain only 10,000 records.
        drop(history_lock);
        std::fs::write(root.join("history.jsonl"), b"").unwrap();
        let safety = crate::safety::Safety::new(backend(Arc::new(TestClock::default())))
            .with_history(root.into());
        let path = root.join("part.3mf");
        std::fs::write(&path, b"test part").unwrap();
        for (id, stop) in [("stop", true), ("cancel", false)] {
            safety
                .prepare(id, &path, "bench", Options::default())
                .await
                .unwrap();
            safety.clear("bench").await.unwrap();
            safety.start(id).await.unwrap();
            if stop {
                safety.stop("bench", id, "part.3mf", None).await.unwrap();
            } else {
                safety.cancel(id).await.unwrap();
            }
        }
        safety.flush_history().await;
        assert!(
            crate::history::query(root, &crate::history::Filter::default())
                .await
                .unwrap()
                .len()
                >= 4
        );
        hook.release.notify_one();
        let summary = task.await.unwrap().unwrap();
        assert_eq!(summary.total.answered, 10000);
        assert_eq!(summary.total.unanswered, 40000);
        assert_eq!(summary.total.good_pieces, 40000);
        assert_eq!(summary.total.bad_pieces, 0);
    })
    .await
    .unwrap();
    *SUMMARY_HOOK.get().unwrap().lock().unwrap() = None;
    drop(result_lock);
}

#[test]
fn result_cli_parses_judgments_filters_and_reports() {
    use clap::Parser as _;
    #[derive(clap::Parser)]
    struct Args {
        #[command(flatten)]
        flags: cli::Flags,
    }
    for args in [
        vec!["result", "job", "good"],
        vec![
            "result",
            "job",
            "bad",
            "--count",
            "2",
            "--reason",
            "layer-shift",
            "--note",
            "Two shifted",
        ],
        vec![
            "result",
            "list",
            "--printer",
            "bench",
            "--since",
            "2026-10-01T00:00:00+01:00",
            "--limit",
            "5",
        ],
        vec!["result", "summary", "--json"],
        vec!["result", "show", "job"],
    ] {
        let flags = Args::try_parse_from(args).unwrap().flags;
        let (method, path, _) = flags.request().unwrap();
        assert_eq!(method, if flags.target == "job" { "POST" } else { "GET" });
        assert!(path.starts_with("/api/v1/results"));
        if path.contains("since=") {
            assert!(path.contains("%2B01%3A00"));
        }
    }
    for args in [
        vec!["result", "job"],
        vec!["result", "job", "bad", "--limit", "5"],
        vec!["result", "show"],
        vec!["result", "list", "--count", "1"],
        vec!["result", "summary", "--limit", "5"],
        vec!["result", "job", "good", "--reason", "warped"],
    ] {
        assert!(Args::try_parse_from(args).unwrap().flags.request().is_err());
    }
}

#[tokio::test]
async fn saved_future_fields_and_corrupt_complete_tail_preserve_previous_answers() {
    let dir = tempfile::tempdir().unwrap();
    let r = record(0);
    crate::history::append(dir.path(), &r).await.unwrap();
    let a = save(
        dir.path(),
        r.job_id.as_ref().unwrap(),
        judgment(Verdict::Good, Some(2), None),
    )
    .await
    .unwrap();
    let mut value = serde_json::to_value(&a).unwrap();
    value["future"] = serde_json::json!({"field":true});
    let path = dir.path().join("results.jsonl");
    let valid = format!("{value}\n");
    std::fs::write(&path, &valid).unwrap();
    assert!(load(dir.path()).await.unwrap().warning.is_none());
    assert_eq!(
        load(dir.path())
            .await
            .unwrap()
            .newest(&r)
            .unwrap()
            .judgment
            .count,
        Some(2)
    );
    let damaged = format!("{valid}not json\n");
    std::fs::write(&path, &damaged).unwrap();
    let results = load(dir.path()).await.unwrap();
    assert!(results.warning.is_some());
    assert!(results.newest(&r).is_some());
    assert!(save(
        dir.path(),
        r.job_id.as_ref().unwrap(),
        judgment(Verdict::Bad, None, None)
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), damaged);
}

#[test]
fn result_api_fields_have_documented_tables() {
    use crate::api_field_docs::assert_fields;
    let answer = Answer {
        printer: "bench".into(),
        job_id: "job".into(),
        started_at: crate::history::now(),
        recorded_at: crate::history::now(),
        judgment: SavedJudgment {
            verdict: Verdict::Bad,
            count: Some(2),
            reason: Some(Reason::Warped),
            note: Some("Corners lifted".into()),
        },
        pieces: Some(4),
        filament_preset: Some("PLA".into()),
    };
    assert_fields(&answer, "### Result answer fields");
    assert_fields(
        &Judgment {
            verdict: Verdict::Bad,
            count: Some(2),
            reason: Some(Reason::Warped),
            note: Some("Corners lifted".into()),
        },
        "### Result judgment request fields",
    );
    assert_fields(
        &Unjudged {
            prints: vec![],
            warning: Some("Read the file".into()),
        },
        "### Unjudged prints response fields",
    );
    assert_fields(
        &Shown {
            history: record(0),
            answers: vec![answer],
            warning: Some("Read the file".into()),
        },
        "### Result show response fields",
    );
    assert_fields(&Counts::default(), "### Result quality counts fields");
    assert_fields(
        &Summary {
            total: Counts::default(),
            printers: BTreeMap::new(),
            filament_presets: BTreeMap::new(),
            files: BTreeMap::new(),
            warning: Some("Read the file".into()),
        },
        "### Result quality summary fields",
    );
}

#[tokio::test]
async fn result_routes_reject_unrecognized_hosts_without_a_login() {
    let root = tempfile::tempdir().unwrap();
    let mut config = crate::ServerConfig::default();
    config.storage.data_dir = root.path().into();
    let app = crate::router(backend(Arc::new(TestClock::default())), config);
    for (method, path) in [
        ("GET", "/api/v1/results"),
        ("GET", "/api/v1/results/summary"),
        ("POST", "/api/v1/results/job"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", "foreign.example")
                    .header("content-type", "application/json")
                    .body(Body::from("{\"verdict\":\"good\"}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

fn answer(n: usize) -> Answer {
    let r = record(n);
    Answer {
        printer: r.printer,
        job_id: r.job_id.unwrap(),
        started_at: r.started_at.unwrap(),
        recorded_at: r.ended_at,
        judgment: SavedJudgment {
            verdict: Verdict::Good,
            count: Some(2),
            reason: None,
            note: None,
        },
        pieces: Some(2),
        filament_preset: None,
    }
}
fn write_answers(root: &Path, answers: impl IntoIterator<Item = Answer>) {
    use std::io::Write as _;
    let path = root.join("results.jsonl");
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    for answer in answers {
        file.write_all(store::line(&answer).unwrap().as_bytes())
            .unwrap();
    }
    file.flush().unwrap();
    private(&path);
}

#[tokio::test]
async fn torn_tails_are_preserved_privately_and_next_writes_survive_restart() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for n in 0..3 {
        crate::history::append(root, &record(n)).await.unwrap();
    }
    write_answers(root, [answer(0), answer(1)]);
    let tail = b"{\"verdict\":\"goo\xff";
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("results.jsonl"))
        .unwrap()
        .write_all(tail)
        .unwrap();
    assert!(load(root).await.unwrap().warning.is_some());
    save(
        root,
        record(2).job_id.as_deref().unwrap(),
        judgment(Verdict::Good, None, None),
    )
    .await
    .unwrap();
    assert_eq!(load(root).await.unwrap().answers.len(), 3);
    assert!(load(root).await.unwrap().warning.is_none());
    assert_eq!(
        std::fs::read(root.join("results.jsonl.damaged")).unwrap(),
        tail
    );

    let path = root.join("result-context.jsonl");
    std::fs::write(&path, b"{\"job_id\":\"old\",\"pieces\":2}\n{torn").unwrap();
    private(&path);
    context::save(
        root,
        context::Context {
            job_id: "next".into(),
            pieces: Some(4),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let contexts = context::load_all(root).await.unwrap();
    assert_eq!(contexts.get("old").unwrap().pieces, Some(2));
    assert_eq!(contexts.get("next").unwrap().pieces, Some(4));
    assert_eq!(
        std::fs::read(root.join("result-context.jsonl.damaged")).unwrap(),
        b"{torn"
    );
    // A second recovery appends to the backup instead of overwriting earlier evidence.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"another torn line")
        .unwrap();
    context::save(
        root,
        context::Context {
            job_id: "last".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(root.join("result-context.jsonl.damaged")).unwrap(),
        b"{tornanother torn line"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for name in ["results.jsonl.damaged", "result-context.jsonl.damaged"] {
            assert_eq!(
                std::fs::metadata(root.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}

#[tokio::test]
async fn complete_middle_damage_and_unwritable_backup_never_discard_bytes() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_answers(root, [answer(0)]);
    let path = root.join("results.jsonl");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"broken\n{torn")
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(store::append(root, answer(1)).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!root.join("results.jsonl.damaged").exists());
    write_answers(root, [answer(0)]);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{torn")
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    std::fs::create_dir(root.join("results.jsonl.damaged")).unwrap();
    assert!(store::append(root, answer(1)).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let context_path = root.join("result-context.jsonl");
    std::fs::write(&context_path, b"broken\n{torn").unwrap();
    private(&context_path);
    assert!(context::save(root, context::Context::default())
        .await
        .is_err());
    assert_eq!(std::fs::read(&context_path).unwrap(), b"broken\n{torn");
}

#[tokio::test]
async fn damaged_oversized_or_over_count_context_is_optional_for_saves_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let r = record(0);
    crate::history::append(root, &r).await.unwrap();
    let path = root.join("result-context.jsonl");
    for case in ["damaged", "over_count", "oversized"] {
        match case {
            "damaged" => std::fs::write(&path, b"broken\n").unwrap(),
            "over_count" => {
                std::fs::write(&path, "{\"job_id\":\"old\",\"pieces\":4}\n".repeat(50_001)).unwrap()
            }
            _ => std::fs::File::create(&path)
                .unwrap()
                .set_len(store::MAX_BYTES + 1)
                .unwrap(),
        }
        private(&path);
        let a = save(
            root,
            r.job_id.as_deref().unwrap(),
            judgment(Verdict::Good, None, None),
        )
        .await
        .unwrap();
        assert_eq!(a.pieces, None);
        assert_eq!(a.judgment.count, None);
        assert_eq!(a.filament_preset, None);
        let totals = summary(root, &Filter::default()).await.unwrap();
        assert_eq!(totals.total.answered, 1);
        assert_eq!(totals.total.unknown_piece_counts, 1);
        assert!(totals.warning.unwrap().contains("preparation details"));
        assert_eq!(totals.filament_presets.get("Unknown").unwrap().answered, 1);
    }
}

#[tokio::test]
async fn retention_removes_old_corrections_before_answers_outside_history() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // 4,000 obsolete corrections and 6,000 current answers, including absent history.
    write_answers(
        root,
        std::iter::repeat_with(|| answer(0))
            .take(4_000)
            .chain((0..6_000).map(answer)),
    );
    // A torn tail at the count limit is still recoverable before compaction.
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("results.jsonl"))
        .unwrap()
        .write_all(b"{torn")
        .unwrap();
    crate::history::append(root, &record(0)).await.unwrap();
    crate::history::append(root, &record(6_000)).await.unwrap();
    store::append(root, answer(6_000)).await.unwrap();
    assert_eq!(
        std::fs::read(root.join("results.jsonl.damaged")).unwrap(),
        b"{torn"
    );
    let results = load(root).await.unwrap();
    assert_eq!(results.answers.len(), 10_000);
    assert_eq!(
        results
            .answers
            .iter()
            .filter(|a| a.job_id == answer(0).job_id)
            .count(),
        4_000
    );
    assert!(results.newest(&record(5_999)).is_some());
    assert!(results.newest(&record(6_000)).is_some());
    // With no corrections, the oldest answer outside history goes first.
    write_answers(root, (0..10_000).map(answer));
    store::append(root, answer(10_000)).await.unwrap();
    let results = load(root).await.unwrap();
    assert_eq!(results.answers.len(), 10_000);
    assert!(results.newest(&record(0)).is_some());
    assert!(results.newest(&record(1)).is_none());
    assert!(results.newest(&record(10_000)).is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(root.join("results.jsonl"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test]
async fn retention_refuses_to_lose_latest_answers_in_history_or_prune_with_damaged_history() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_answers(root, (0..10_000).map(answer));
    let mut history =
        std::io::BufWriter::new(std::fs::File::create(root.join("history.jsonl")).unwrap());
    for n in 0..10_000 {
        writeln!(history, "{}", serde_json::to_string(&record(n)).unwrap()).unwrap();
    }
    history.flush().unwrap();
    drop(history);
    let before = std::fs::read(root.join("results.jsonl")).unwrap();
    let error = store::append(root, answer(10_000)).await.unwrap_err();
    assert!(error.to_string().contains("no room"));
    assert_eq!(std::fs::read(root.join("results.jsonl")).unwrap(), before);
    std::fs::write(root.join("history.jsonl"), b"broken\n").unwrap();
    assert!(store::append(root, answer(10_000)).await.is_err());
    assert_eq!(std::fs::read(root.join("results.jsonl")).unwrap(), before);
}

#[tokio::test]
async fn context_compaction_keeps_newest_history_and_recent_jobs() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let r = record(0);
    crate::history::append(root, &r).await.unwrap();
    let path = root.join("result-context.jsonl");
    let old = "2020-01-01T00:00:00Z";
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    for n in 0..50_001 {
        let c = context::Context {
            job_id: match n {
                0 | 1 => r.job_id.clone().unwrap(),
                2 => "recent".into(),
                _ => format!("old-{n}"),
            },
            prepared_at: Some(if n == 2 {
                crate::history::now()
            } else {
                old.into()
            }),
            pieces: Some(if n == 1 { 4 } else { 2 }),
            filament_preset: None,
        };
        file.write_all(store::line(&c).unwrap().as_bytes()).unwrap();
    }
    file.flush().unwrap();
    drop(file);
    private(&path);
    context::save(
        root,
        context::Context {
            job_id: "new".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let contexts = context::load_all(root).await.unwrap();
    assert_eq!(contexts.len(), 3);
    assert_eq!(
        contexts.get(r.job_id.as_deref().unwrap()).unwrap().pieces,
        Some(4)
    );
    assert!(contexts.contains_key("recent"));
    assert!(contexts.contains_key("new"));
}

#[tokio::test]
async fn third_reader_waits_briefly_and_warnings_log_only_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let first = store::query_permit(root).await.unwrap();
    let second = store::query_permit(root).await.unwrap();
    let waiter_root = root.to_owned();
    let task = tokio::spawn(async move { load(&waiter_root).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!task.is_finished());
    drop(first);
    assert!(tokio::time::timeout(Duration::from_millis(400), task)
        .await
        .unwrap()
        .unwrap()
        .is_ok());
    let first = store::query_permit(root).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(400), load(root))
        .await
        .unwrap()
        .is_err());
    drop((first, second));
    let changed = super::export::warning_changed;
    assert!(changed(root, Some("damaged")));
    assert!(!changed(root, Some("damaged")));
    assert!(changed(root, Some("unreadable")));
    assert!(!changed(root, None));
    assert!(changed(root, Some("unreadable")));
    assert!(!changed(root, None));
}

#[tokio::test]
async fn byte_limit_compacts_before_appending_and_keeps_answers_while_they_fit() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("results.jsonl");
    let mut value = serde_json::to_value(answer(0)).unwrap();
    value["future_padding"] = serde_json::json!("x".repeat(3_500));
    let line = format!("{value}\n");
    assert!(line.len() as u64 <= store::MAX_LINE);
    let padded = format!(
        "{}{line}",
        " ".repeat(store::MAX_LINE as usize - line.len())
    );
    let count = store::MAX_BYTES as usize / padded.len();
    assert!(count < store::MAX_ANSWERS);
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    for _ in 0..count {
        file.write_all(padded.as_bytes()).unwrap();
    }
    file.flush().unwrap();
    drop(file);
    private(&path);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), store::MAX_BYTES);
    store::append(root, answer(1)).await.unwrap();
    let results = load(root).await.unwrap();
    assert_eq!(results.answers.len(), count + 1);
    assert!(results.newest(&record(0)).is_some());
    assert!(results.newest(&record(1)).is_some());
    assert!(std::fs::metadata(&path).unwrap().len() < store::MAX_BYTES);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_result_workers_do_not_hold_preparation_or_machine_actions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut releases = Vec::new();
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let (release, stalled) = std::sync::mpsc::channel::<()>();
        let entered = Arc::new(tokio::sync::Notify::new());
        let worker_entered = entered.clone();
        let worker_root = root.to_owned();
        tasks.push(tokio::spawn(async move {
            store::worker(&worker_root, move || {
                worker_entered.notify_one();
                // A timeout keeps a failed test from leaving a blocked disk worker.
                let _ = stalled.recv_timeout(Duration::from_secs(10));
                Ok(())
            })
            .await
        }));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        releases.push(release);
    }
    let inner = backend(Arc::new(TestClock::default()));
    tokio::time::timeout(
        Duration::from_millis(600),
        context::prepared(root, "waiting", None, false, inner.as_ref()),
    )
    .await
    .unwrap();
    let safety = crate::safety::Safety::new(inner).with_history(root.into());
    let path = root.join("part.3mf");
    std::fs::write(&path, b"test part").unwrap();
    // Both disk permits stay occupied throughout preparation, Start, Stop and Cancel.
    tokio::time::timeout(Duration::from_secs(3), async {
        for (id, stop) in [("stop", true), ("cancel", false)] {
            safety
                .prepare(id, &path, "bench", Options::default())
                .await
                .unwrap();
            safety.clear("bench").await.unwrap();
            safety.start(id).await.unwrap();
            if stop {
                safety.stop("bench", id, "part.3mf", None).await.unwrap();
            } else {
                safety.cancel(id).await.unwrap();
            }
        }
        safety.flush_history().await;
        assert!(
            crate::history::query(root, &crate::history::Filter::default())
                .await
                .unwrap()
                .len()
                >= 4
        );
    })
    .await
    .unwrap();
    for release in releases {
        release.send(()).unwrap();
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
}
