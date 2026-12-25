use super::*;
use crate::{
    backend::{Backend, Estimate, JobState, Options},
    safety::Safety,
    simulated::{Clock, Simulated},
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

fn dir() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.lane/care-tests");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}
fn at(s: &str) -> OffsetDateTime {
    timestamp(s).unwrap()
}
fn request(name: &str) -> Add {
    Add {
        printer: "bench".into(),
        name: name.into(),
        hours: Some(1.0),
        days: None,
        grams: None,
        note: String::new(),
    }
}
fn record(n: usize) -> Record {
    serde_json::from_value(serde_json::json!({"printer":"bench","printer_kind":"simulated","job_id":format!("job{n}"),"outcome":"done","started_at":"2026-12-01T00:00:00Z","ended_at":"2026-12-01T01:00:00Z","duration_seconds":3600,"estimate":{"filament_g":10.0,"seconds":10800}})).unwrap()
}
fn task() -> Task {
    Task {
        id: "a".repeat(32),
        printer: "bench".into(),
        name: "Inspect nozzle".into(),
        hours: None,
        days: None,
        grams: None,
        last_done: "2026-12-01T00:00:00Z".into(),
        note: String::new(),
        baseline: Usage::default(),
    }
}
fn due(state: &State, now: &str) -> bool {
    entries(state, at(now), false).unwrap().tasks[0].due
}

#[test]
fn care_intervals_alone_together_and_exact_limits() {
    for mask in 1..8 {
        let mut t = task();
        if mask & 1 != 0 {
            t.hours = Some(1.0);
        }
        if mask & 2 != 0 {
            t.days = Some(1);
        }
        if mask & 4 != 0 {
            t.grams = Some(10.0);
        }
        let mut state = State {
            tasks: vec![t],
            ..State::default()
        };
        state.totals.insert(
            "bench".into(),
            Usage {
                seconds: 3599,
                grams: 9.999,
                ..Usage::default()
            },
        );
        assert!(!due(&state, "2026-12-01T23:59:59Z"));
        if mask & 1 != 0 {
            state.totals.get_mut("bench").unwrap().seconds = 3600;
            assert!(due(&state, "2026-12-01T23:59:59Z"));
            state.totals.get_mut("bench").unwrap().seconds = 3599;
        }
        if mask & 2 != 0 {
            assert!(due(&state, "2026-12-02T00:00:00Z"));
        }
        if mask & 4 != 0 {
            state.totals.get_mut("bench").unwrap().grams = 10.0;
            assert!(due(&state, "2026-12-01T23:59:59Z"));
        }
    }
}
#[test]
fn care_clock_back_time_zones_and_unknown_outcomes() {
    let mut t = task();
    t.days = Some(1);
    t.last_done = "2026-12-01T01:00:00+01:00".into();
    let mut state = State {
        tasks: vec![t],
        ..State::default()
    };
    assert!(!due(&state, "2026-11-30T23:59:59Z"));
    assert!(due(&state, "2026-12-01T19:00:00-05:00"));
    let mut records = Vec::new();
    for (i, outcome) in [
        "done",
        "stopped",
        "cancelled",
        "failed",
        "ended",
        "unresolved_after_restart",
    ]
    .iter()
    .enumerate()
    {
        let mut r = record(i);
        r.outcome = (*outcome).into();
        records.push(r);
    }
    count(&mut state, &records).unwrap();
    let u = &state.totals["bench"];
    assert_eq!(u.seconds, 4 * 3600);
    assert_eq!(u.unknown_seconds, 2 * 3600);
    assert_eq!(u.grams, 10.0);
    assert_eq!(u.unknown_grams_jobs, 5);
    state.tasks[0].hours = Some(5.0);
    state.tasks[0].days = None;
    assert!(!due(&state, "2026-12-02T00:00:00Z")); // Unknown time is never silently added to known time.
    let mut missing = record(7);
    missing.outcome = "ended".into();
    missing.duration_seconds = None;
    count(&mut state, &[missing]).unwrap();
    assert_eq!(state.totals["bench"].unknown_seconds, 18000);
    assert!(entries(&state, at("2026-12-02T00:00:00Z"), false)
        .unwrap()
        .tasks[0]
        .detail
        .contains("plus up to 5.00 h"));
}
#[tokio::test]
async fn care_done_resets_only_its_task_and_survives_restart() {
    let root = dir();
    let a = add(root.path(), request("Nozzle")).await.unwrap();
    let b = add(root.path(), request("Belts")).await.unwrap();
    crate::history::append(root.path(), &record(0))
        .await
        .unwrap();
    assert_eq!(list(root.path(), true).await.unwrap().tasks.len(), 2);
    done(root.path(), &a.id, Some("Inspected cold".into()))
        .await
        .unwrap();
    let due = list(root.path(), true).await.unwrap();
    assert_eq!(due.tasks.len(), 1);
    assert_eq!(due.tasks[0].task.id, b.id);
    assert_eq!(
        log(root.path(), "bench").await.unwrap()[0].note,
        "Inspected cold"
    );
    // Reloading disk state and rereading the same journal cannot add usage twice.
    assert_eq!(
        list(root.path(), true).await.unwrap().tasks[0]
            .usage
            .seconds,
        3600
    );
    crate::history::append(root.path(), &record(0))
        .await
        .unwrap();
    assert_eq!(list(root.path(), true).await.unwrap().tasks.len(), 1);
    remove(root.path(), &b.id).await.unwrap();
    assert!(list(root.path(), true).await.unwrap().tasks.is_empty());
    assert!(remove(root.path(), &b.id).await.is_err());
}
#[tokio::test]
async fn care_more_than_ten_thousand_records_rotation_and_restart() {
    let root = dir();
    let mut req = request("Nozzle");
    req.hours = Some(10002.0);
    add(root.path(), req).await.unwrap();
    let records: Vec<_> = (0..10000).map(record).collect();
    let mut bytes = Vec::new();
    for r in &records {
        serde_json::to_writer(&mut bytes, r).unwrap();
        bytes.push(b'\n');
    }
    std::fs::write(root.path().join("history.jsonl"), bytes).unwrap();
    assert!(!list(root.path(), false).await.unwrap().tasks[0].due);
    for n in 10000..10002 {
        crate::history::append(root.path(), &record(n))
            .await
            .unwrap();
    }
    assert_eq!(
        crate::history::journal(root.path()).await.unwrap().len(),
        10000
    );
    for _ in 0..2 {
        let list = list(root.path(), true).await.unwrap();
        assert_eq!(list.tasks[0].usage.seconds, 10002 * 3600);
    }
    // Crash between durable history append and care checkpoint: catch up exactly once.
    let mut journal = crate::history::journal(root.path()).await.unwrap();
    journal.remove(0);
    journal.push(record(10002));
    let mut bytes = Vec::new();
    for r in &journal {
        serde_json::to_writer(&mut bytes, r).unwrap();
        bytes.push(b'\n');
    }
    std::fs::write(root.path().join("history.jsonl"), bytes).unwrap();
    for _ in 0..2 {
        assert_eq!(
            list(root.path(), true).await.unwrap().tasks[0]
                .usage
                .seconds,
            10003 * 3600
        );
    }
}
#[tokio::test]
async fn care_damaged_oversized_unknown_fields_and_private_files() {
    for oversized in [false, true] {
        let root = dir();
        let path = root.path().join("care.json");
        if oversized {
            let f = std::fs::File::create(&path).unwrap();
            f.set_len(MAX_BYTES + 1).unwrap();
        } else {
            std::fs::write(&path, b"{damaged").unwrap();
        }
        let list = list(root.path(), false).await.unwrap();
        assert!(list.tasks.is_empty());
        assert!(list.warning.unwrap().contains("put aside"));
        assert!(std::fs::read_dir(root.path()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("care.damaged-")));
        assert!(list_after_damage(root.path()).await);
        add(root.path(), request("New task")).await.unwrap();
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["future"] = serde_json::json!({"optional":true});
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(
            super::list(root.path(), false).await.unwrap().tasks.len(),
            1
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }
}
async fn list_after_damage(root: &Path) -> bool {
    list(root, false).await.unwrap().warning.is_some()
}
#[tokio::test]
async fn care_due_names_never_wait_for_history() {
    let root = dir();
    let mut due = request("Oil the rods");
    due.hours = Some(1.0);
    add(root.path(), due).await.unwrap();
    let mut state = load(root.path()).await.unwrap();
    for task in &mut state.tasks {
        state
            .totals
            .entry(task.printer.clone())
            .or_default()
            .seconds = 7200;
    }
    save(root.path(), &state).await.unwrap();
    let _held = crate::history::lock(root.path()).await.unwrap();
    let names = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        due_names(root.path()),
    )
    .await
    .unwrap();
    assert_eq!(names.values().flatten().count(), 1);
}
#[tokio::test]
async fn care_two_writers_keep_both_changes() {
    let root = dir();
    let (a, b) = tokio::join!(
        add(root.path(), request("Nozzle")),
        add(root.path(), request("Rods"))
    );
    assert_ne!(a.unwrap().id, b.unwrap().id);
    assert_eq!(list(root.path(), false).await.unwrap().tasks.len(), 2);
    let r = record(0);
    let (a, b) = tokio::join!(
        crate::history::append(root.path(), &r),
        list(root.path(), false)
    );
    a.unwrap();
    b.unwrap();
    assert!(list(root.path(), false)
        .await
        .unwrap()
        .tasks
        .iter()
        .all(|t| t.usage.seconds == 3600));
}
#[test]
fn care_rejects_unbounded_or_invalid_input_and_suggestions_add_nothing() {
    for n in [0.0, -1.0, f64::NAN, f64::INFINITY, 1_000_001.0] {
        let mut r = request("Nozzle");
        r.hours = Some(n);
        assert!(r.validate().is_err());
    }
    let mut r = request("Nozzle");
    r.hours = None;
    assert!(r.validate().is_err());
    r.days = Some(0);
    assert!(r.validate().is_err());
    let mut r = request("Nozzle");
    r.note = "x".repeat(1025);
    assert!(r.validate().is_err());
    assert!(suggest("bench").unwrap()["note"]
        .as_str()
        .unwrap()
        .contains("not any maker's instructions"));
    assert!(suggest("printer; start").is_err());
    let mut state = State {
        tasks: vec![task(); MAX_TASKS + 1],
        ..State::default()
    };
    assert!(validate(&state).is_err());
    state.tasks.clear();
    state.seen = VecDeque::from(vec!["a".repeat(64); MAX_SEEN + 1]);
    assert!(validate(&state).is_err());
}
#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
fn simulated(clock: Arc<TestClock>) -> Arc<Simulated> {
    let config = toml::from_str(
        "[backend]\nkind='simulated'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Synthetic'\n",
    )
    .unwrap();
    Arc::new(Simulated::new(config, clock).unwrap())
}
async fn prepare(safety: &Safety, root: &Path, id: &str) -> Estimate {
    let path = root.join("part.3mf");
    std::fs::write(&path, b"synthetic model").unwrap();
    safety
        .prepare(id, &path, "bench", Options::default())
        .await
        .unwrap()
}
#[tokio::test]
async fn care_simulated_print_due_in_three_places_and_done_clears_it() {
    let root = dir();
    let clock = Arc::new(TestClock::default());
    let raw = simulated(clock.clone());
    let safety = Safety::new(raw.clone()).with_history(root.path().into());
    let mut req = request("Inspect nozzle");
    req.hours = None;
    req.grams = Some(0.015);
    let task = add(root.path(), req).await.unwrap();
    prepare(&safety, root.path(), "finished").await;
    safety.clear("bench").await.unwrap();
    safety.start("finished").await.unwrap();
    clock.0.store(60, Ordering::SeqCst);
    raw.history_finish("finished", JobState::Done);
    safety.poll_history(false).await.unwrap();
    safety.flush_history().await;
    assert_eq!(list(root.path(), true).await.unwrap().tasks.len(), 1);
    let printers = safety.printers().await.unwrap();
    assert_eq!(
        printer_values(root.path(), &printers).await.unwrap()[0]["care_due"][0],
        "Inspect nozzle"
    );
    assert!(printer_text(root.path(), &printers)
        .await
        .contains("Care due: Inspect nozzle"));
    let estimate = prepare(&safety, root.path(), "review").await;
    assert!(estimate
        .note
        .unwrap()
        .contains("Printer care due: Inspect nozzle"));
    safety.clear("bench").await.unwrap();
    let confirmations = crate::confirmation::Confirmations::new(None);
    let challenge = confirmations
        .issue(
            &safety,
            crate::confirmation::Intent {
                action: "start".into(),
                printer: "bench".into(),
                job: Some("review".into()),
            },
            std::time::Duration::ZERO,
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(challenge.summary.matches("Printer care due:").count(), 1);
    let mut config = crate::ServerConfig::default();
    config.storage.data_dir = root.path().into();
    let app = crate::router(raw, config);
    let (status, report) = api(
        app.clone(),
        "GET",
        "/api/v1/jobs/review",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(report["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("Printer care due"));
    done(root.path(), &task.id, None).await.unwrap();
    assert!(list(root.path(), true).await.unwrap().tasks.is_empty());
    assert_eq!(
        printer_values(root.path(), &printers).await.unwrap()[0]["care_due"],
        serde_json::json!([])
    );
    let (_, report) = api(
        app,
        "GET",
        "/api/v1/jobs/review",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert!(!report["estimate"]["note"]
        .as_str()
        .unwrap_or_default()
        .contains("Printer care due"));
    safety.flush_history().await;
}
#[tokio::test]
async fn care_stop_and_cancel_while_care_is_locked_and_cannot_be_written() {
    for stop in [false, true] {
        let root = dir();
        let raw = simulated(Arc::new(TestClock::default()));
        let safety = Safety::new(raw).with_history(root.path().into());
        add(root.path(), request("Nozzle")).await.unwrap();
        prepare(&safety, root.path(), "running").await;
        safety.clear("bench").await.unwrap();
        safety.start("running").await.unwrap();
        safety.flush_history().await;
        // A directory at the save path is unreadable/unwritable as a care state file.
        let bad = root.path().join("care.json");
        std::fs::rename(&bad, root.path().join("saved-care.json")).unwrap();
        std::fs::create_dir(&bad).unwrap();
        let held = lock(root.path()).await.unwrap();
        let pending = add(root.path(), request("Pending writer"));
        tokio::pin!(pending);
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(pending.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            // Confirmation issuance must also bypass care, including its damaged file.
            crate::confirmation::Confirmations::new(None)
                .issue(
                    &safety,
                    crate::confirmation::Intent {
                        action: if stop { "stop" } else { "cancel" }.into(),
                        printer: "bench".into(),
                        job: if stop { None } else { Some("running".into()) },
                    },
                    std::time::Duration::ZERO,
                    std::time::Duration::from_secs(60),
                )
                .await?;
            if stop {
                safety
                    .stop("bench", "running", "part.3mf", None)
                    .await
                    .map(|_| ())
            } else {
                safety.cancel("running").await.map(|_| ())
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            safety.job("running").await.unwrap().state,
            JobState::Cancelled
        );
        drop(held);
        assert!(pending.await.is_err());
        safety.flush_history().await;
        assert!(
            crate::history::query(root.path(), &crate::history::Filter::default())
                .await
                .unwrap()
                .iter()
                .any(|r| r.job_id.as_deref() == Some("running"))
        );
    }
}

async fn api(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: serde_json::Value,
    origin: Option<&str>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt as _;
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json");
    if let Some(origin) = origin {
        request = request.header("Origin", origin);
    }
    let response = app
        .oneshot(
            request
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 8 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}
#[tokio::test]
async fn care_api_routes_auth_origin_and_printer_json() {
    use axum::http::StatusCode;
    let root = dir();
    let config = |login: bool| {
        let mut c = crate::ServerConfig::default();
        c.storage.data_dir = root.path().into();
        if login {
            c.login = Some(("user".into(), "synthetic-password".into()));
        }
        c
    };
    let app = crate::router(simulated(Arc::new(TestClock::default())), config(false));
    let (status, created) = api(
        app.clone(),
        "POST",
        "/api/v1/care",
        serde_json::to_value(request("Nozzle")).unwrap(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap();
    crate::history::append(root.path(), &record(0))
        .await
        .unwrap();
    let (status, list) = api(
        app.clone(),
        "GET",
        "/api/v1/care?due=true",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["tasks"][0]["due"], true);
    let (_, printers) = api(
        app.clone(),
        "GET",
        "/api/v1/printers",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(printers[0]["care_due"][0], "Nozzle");
    let (status, _) = api(
        app.clone(),
        "POST",
        &format!("/api/v1/care/{id}/done"),
        serde_json::json!({"note":"Checked"}),
        Some("http://elsewhere.invalid"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api(
        app.clone(),
        "POST",
        &format!("/api/v1/care/{id}/done"),
        serde_json::json!({"note":"Checked"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, log) = api(
        app.clone(),
        "GET",
        "/api/v1/care/log?printer=bench",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(log[0]["note"], "Checked");
    let (_, suggest) = api(
        app.clone(),
        "GET",
        "/api/v1/care/suggest?printer=bench",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(suggest["commands"].as_array().unwrap().len(), 3);
    let (_, due) = api(
        app.clone(),
        "GET",
        "/api/v1/care?due=true",
        serde_json::Value::Null,
        None,
    )
    .await;
    assert!(due["tasks"].as_array().unwrap().is_empty());
    let (status, _) = api(
        app.clone(),
        "DELETE",
        &format!("/api/v1/care/{id}"),
        serde_json::Value::Null,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let secured = crate::router(simulated(Arc::new(TestClock::default())), config(true));
    for (method, uri) in [
        ("GET", "/api/v1/care"),
        ("POST", "/api/v1/care"),
        ("POST", "/api/v1/care/x/done"),
        ("DELETE", "/api/v1/care/x"),
        ("GET", "/api/v1/care/log?printer=bench"),
        ("GET", "/api/v1/care/suggest?printer=bench"),
    ] {
        assert_eq!(
            api(secured.clone(), method, uri, serde_json::json!({}), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn care_done_with_clock_back_keeps_date_and_grams_reset_exactly() {
    let root = dir();
    let mut req = request("Filament path");
    req.hours = None;
    req.grams = Some(0.2);
    let task = add(root.path(), req).await.unwrap();
    let mut r = record(0);
    r.estimate.as_mut().unwrap().filament_g = Some(0.1);
    crate::history::append(root.path(), &r).await.unwrap();
    // Future timestamp models moving the system clock backward after adding a task.
    {
        let _lock = lock(root.path()).await.unwrap();
        let mut state = load(root.path()).await.unwrap();
        state.tasks[0].last_done = "2099-01-01T00:00:00Z".into();
        save(root.path(), &state).await.unwrap();
    }
    let completed = done(root.path(), &task.id, None).await.unwrap();
    assert_eq!(completed.last_done, "2099-01-01T00:00:00Z");
    r.job_id = Some("later".into());
    r.estimate.as_mut().unwrap().filament_g = Some(0.2);
    crate::history::append(root.path(), &r).await.unwrap();
    let entry = list(root.path(), true).await.unwrap().tasks.remove(0);
    assert_eq!(entry.usage.grams, 0.2);
    assert!(entry.due);
}
#[test]
fn care_unsent_cancel_and_missing_time_are_not_zero_usage_claims() {
    let mut state = State::default();
    let mut unsent = record(0);
    unsent.outcome = "cancelled".into();
    unsent.started_at = None;
    unsent.duration_seconds = None;
    count(&mut state, &[unsent]).unwrap();
    assert!(state.totals.is_empty());
    let mut lost = record(1);
    lost.outcome = "ended".into();
    lost.duration_seconds = None;
    lost.estimate = None;
    count(&mut state, &[lost]).unwrap();
    assert_eq!(state.totals["bench"].unknown_duration_jobs, 1);
    assert_eq!(state.totals["bench"].unknown_seconds, 0);
    let mut invalid = State::default();
    invalid.tasks.push(task());
    invalid.tasks[0].days = Some(1);
    invalid.tasks[0].last_done = "not a timestamp".into();
    assert!(validate(&invalid).is_err());
    assert!(serde_json::from_slice::<State>(b"{}").is_err());
}
