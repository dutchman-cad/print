//! Public API regressions using an in-process printer mock; no network connections.
use crate::backend::{coverage_tests::Bare, *};
use crate::simulated::Clock;
use crate::{router, ServerConfig};
use axum::{body::Body, http::Request, Router};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::sync::{Barrier, Mutex};
use tower::ServiceExt as _;

const INVALID: &str = "This confirmation is no longer available. Ask for a new confirmation.";
const CHANGED: &str = "The printer changed since you confirmed. Ask for a new confirmation.";
#[derive(Default)]
struct Time(AtomicU64, AtomicU64);
impl Clock for Time {
    fn now(&self) -> Duration {
        Duration::from_secs(
            self.1
                .load(Ordering::SeqCst)
                .saturating_add(self.0.load(Ordering::SeqCst)),
        )
    }
    fn confirmation_now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
struct Mock {
    live: Mutex<Printer>,
    commands: AtomicUsize,
    reads: AtomicUsize,
    barrier: Barrier,
    clock: Arc<Time>,
}
impl Mock {
    fn new(clock: Arc<Time>) -> Self {
        let mut live = crate::backend::coverage_tests::printer();
        live.state = PrinterState::Printing;
        live.job_id = Some("live-one".into());
        live.job_name = Some("Part".into());
        Self {
            live: Mutex::new(live),
            commands: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            barrier: Barrier::new(2),
            clock,
        }
    }
}
impl Backend for Mock {
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async { Ok(vec![self.live.lock().await.clone()]) })
    }
    fn printer<'a>(&'a self, id: &'a str) -> Reply<'a, Printer> {
        Box::pin(async move {
            // Take one counted read if any remain; `fetch_update` is deprecated on newer Rust.
            let mut left = self.reads.load(Ordering::SeqCst);
            let counted = loop {
                let Some(next) = left.checked_sub(1) else {
                    break false;
                };
                match self
                    .reads
                    .compare_exchange(left, next, Ordering::SeqCst, Ordering::SeqCst)
                {
                    Ok(_) => break true,
                    Err(current) => left = current,
                }
            };
            if counted {
                self.barrier.wait().await;
            }
            let mut live = self.live.lock().await.clone();
            live.id = id.into();
            Ok(live)
        })
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a std::path::Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        Bare.prepare(id, path, printer, options)
    }
    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        Bare.start(id)
    }
    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let mut job = Bare.job(id).await?;
            job.state = JobState::Cancelled;
            Ok(job)
        })
    }
    fn pause<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        Bare.pause(id)
    }
    fn resume<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        Bare.resume(id)
    }
    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.job(id)
    }
    fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Bare.forget(id)
    }
    fn stop<'a>(
        &'a self,
        _: &'a str,
        identity: &'a str,
        name: &'a str,
        _: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            let live = self.live.lock().await;
            assert_eq!(live.job_id.as_deref(), Some(identity));
            assert_eq!(live.job_name.as_deref(), Some(name));
            self.commands.fetch_add(1, Ordering::SeqCst);
            // Keep telemetry active to model a command whose completion is not yet reported.
            Ok(live.clone())
        })
    }
}
fn app(dir: &std::path::Path, mock: Arc<Mock>) -> Router {
    let mut config = ServerConfig {
        clock: mock.clock.clone(),
        ..ServerConfig::default()
    };
    config.storage.data_dir = dir.into();
    config.storage.min_free = 0;
    router(mock, config)
}
async fn send(app: &Router, path: &str, body: Value, token: Option<&str>) -> (u16, String) {
    let mut request = Request::post(path).header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("Plugin-Confirmation", token);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let mut body = String::from_utf8(bytes.to_vec()).unwrap();
    if status >= 400 {
        // Every refusal is {"error": "..."}; compare its words.
        let refusal: Value = serde_json::from_str(&body).unwrap();
        if matches!(
            refusal["error"].as_str(),
            Some(INVALID) | Some("The service restarted. Ask for a new confirmation.")
        ) {
            assert_eq!(status, 409);
            assert_eq!(refusal["sent"], false);
            let cli = crate::error_reply::CliError::from_queue(&refusal);
            assert_eq!(cli.document(), refusal);
        }
        body = refusal["error"].as_str().unwrap().into();
    }
    (status, body)
}
async fn challenge(app: &Router) -> String {
    let (status, body) = send(
        app,
        "/api/v1/confirmations",
        json!({"action":"stop", "printer":"p"}),
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
async fn stop(app: &Router, id: &str, path: &str) -> (u16, String) {
    // Distinct headers ensure the challenge, rather than header replay, is tested.
    let token = crate::new_job_id().unwrap().repeat(2);
    send(app, path, json!({"confirmation":id}), Some(&token)).await
}
async fn fresh_stop(app: &Router, mock: &Mock, before: usize) {
    let id = challenge(app).await;
    let (status, body) = stop(app, &id, "/api/v1/printers/p/stop").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(mock.commands.load(Ordering::SeqCst), before + 1);
}
fn fixture() -> (tempfile::TempDir, Arc<Mock>, Router) {
    let dir = tempfile::tempdir().unwrap();
    let mock = Arc::new(Mock::new(Arc::new(Time::default())));
    let app = app(dir.path(), mock.clone());
    (dir, mock, app)
}
#[tokio::test]
async fn simultaneous_confirmation_sends_one_stop_then_fresh_stop_works() {
    let (_dir, mock, app) = fixture();
    let id = challenge(&app).await;
    mock.reads.store(2, Ordering::SeqCst);
    let (a, b) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            stop(&app, &id, "/api/v1/printers/p/stop"),
            stop(&app, &id, "/api/v1/printers/p/stop")
        )
    })
    .await
    .unwrap();
    let (success, refusal) = if a.0 == 200 { (a, b) } else { (b, a) };
    assert_eq!(success.0, 200, "{}", success.1);
    assert_eq!(refusal, (409, INVALID.into()));
    assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
    fresh_stop(&app, &mock, 1).await;
}
#[tokio::test]
async fn expiry_boundary_refuses_then_fresh_stop_works() {
    let (_dir, mock, app) = fixture();
    let id = challenge(&app).await;
    mock.clock.0.store(60, Ordering::SeqCst);
    assert_eq!(
        stop(&app, &id, "/api/v1/printers/p/stop").await,
        (409, INVALID.into())
    );
    assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
    fresh_stop(&app, &mock, 0).await;
}
#[tokio::test]
async fn changed_live_job_refuses_then_fresh_stop_works() {
    let (_dir, mock, app) = fixture();
    let id = challenge(&app).await;
    mock.live.lock().await.job_id = Some("live-two".into());
    assert_eq!(
        stop(&app, &id, "/api/v1/printers/p/stop").await,
        (409, CHANGED.into())
    );
    assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
    fresh_stop(&app, &mock, 0).await;
}
#[tokio::test]
async fn wrong_printer_or_job_refuses_then_fresh_stop_works() {
    for path in ["/api/v1/printers/other/stop", "/api/v1/jobs/other/cancel"] {
        let (_dir, mock, app) = fixture();
        let id = challenge(&app).await;
        assert_eq!(stop(&app, &id, path).await, (409, INVALID.into()));
        assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
        fresh_stop(&app, &mock, 0).await;
    }
}
#[tokio::test]
async fn restart_replay_refuses_then_fresh_stop_works() {
    let (dir, mock, first) = fixture();
    let id = challenge(&first).await;
    assert_eq!(stop(&first, &id, "/api/v1/printers/p/stop").await.0, 200);
    drop(first);
    let restarted = app(dir.path(), mock.clone());
    assert_eq!(
        stop(&restarted, &id, "/api/v1/printers/p/stop").await,
        (409, INVALID.into())
    );
    assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
    fresh_stop(&restarted, &mock, 1).await;
}

#[tokio::test]
async fn confirmation_for_another_job_refuses_then_fresh_stop_works() {
    let (_dir, mock, app) = fixture();
    let (status, body) = send(
        &app,
        "/api/v1/confirmations",
        json!({"action":"cancel", "printer":"p", "job":"one"}),
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let challenge: Value = serde_json::from_str(&body).unwrap();
    let id = challenge["id"].as_str().unwrap();
    assert_eq!(
        stop(&app, id, "/api/v1/jobs/two/cancel").await,
        (409, INVALID.into())
    );
    assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
    fresh_stop(&app, &mock, 0).await;
}

#[tokio::test]
async fn clock_jumps_never_revive_used_confirmation_and_fresh_stop_works() {
    let (dir, mock, first) = fixture();
    mock.clock.0.store(7200, Ordering::SeqCst);
    let used = challenge(&first).await;
    assert_eq!(stop(&first, &used, "/api/v1/printers/p/stop").await.0, 200);
    // Include restart so the persisted ledger must also remember consumption.
    drop(first);
    let restarted = app(dir.path(), mock.clone());
    for (index, now) in [3600, 90000, 0].into_iter().enumerate() {
        mock.clock.0.store(now, Ordering::SeqCst);
        assert_eq!(
            stop(&restarted, &used, "/api/v1/printers/p/stop").await,
            (409, INVALID.into())
        );
        assert_eq!(mock.commands.load(Ordering::SeqCst), index + 1);
        fresh_stop(&restarted, &mock, index + 1).await;
    }
}

#[tokio::test]
async fn day_forward_expires_confirmation_but_fresh_stop_at_zero_works() {
    let (_dir, mock, app) = fixture();
    // A challenge issued at zero is usable immediately.
    fresh_stop(&app, &mock, 0).await;
    let expired = challenge(&app).await;
    mock.clock.0.store(86400, Ordering::SeqCst);
    assert_eq!(
        stop(&app, &expired, "/api/v1/printers/p/stop").await,
        (409, INVALID.into())
    );
    assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
    fresh_stop(&app, &mock, 1).await;
    mock.clock.0.store(0, Ordering::SeqCst);
    fresh_stop(&app, &mock, 2).await;
}

// Corrupt the file before router construction so every challenge uses open's
// unsaved ledger, rather than a previously loaded, healthy saved ledger.
fn memory_fixture() -> (tempfile::TempDir, Arc<Mock>, Router) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("confirmations.json"), b"damaged").unwrap();
    let mock = Arc::new(Mock::new(Arc::new(Time::default())));
    let app = app(dir.path(), mock.clone());
    (dir, mock, app)
}
async fn memory_challenge(app: &Router, action: &str) -> String {
    let mut intent = json!({"action":action, "printer":"p"});
    if action == "cancel" {
        intent["job"] = json!("one");
    }
    let (status, body) = send(app, "/api/v1/confirmations", intent, None).await;
    assert_eq!(status, 201, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
fn memory_route(action: &str) -> &str {
    if action == "stop" {
        "/api/v1/printers/p/stop"
    } else {
        "/api/v1/jobs/one/cancel"
    }
}
#[tokio::test]
async fn memory_stop_and_cancel_are_single_use_and_bound_to_intent() {
    for action in ["stop", "cancel"] {
        let (dir, mock, app) = memory_fixture();
        let id = memory_challenge(&app, action).await;
        for wrong in [
            "/api/v1/printers/other/stop",
            "/api/v1/jobs/two/cancel",
            if action == "stop" {
                "/api/v1/jobs/one/cancel"
            } else {
                "/api/v1/printers/p/stop"
            },
        ] {
            assert_eq!(stop(&app, &id, wrong).await, (409, INVALID.into()));
            assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
        }
        assert_eq!(stop(&app, &id, memory_route(action)).await.0, 200);
        assert_eq!(
            stop(&app, &id, memory_route(action)).await,
            (409, INVALID.into())
        );
        assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
        assert_eq!(
            std::fs::read(dir.path().join("confirmations.json")).unwrap(),
            b"damaged"
        );
    }
}
#[tokio::test]
async fn memory_stop_and_cancel_expire_at_the_boundary() {
    for action in ["stop", "cancel"] {
        for now in [59, 60, 61] {
            let (_dir, mock, app) = memory_fixture();
            let id = memory_challenge(&app, action).await;
            mock.clock.0.store(now, Ordering::SeqCst);
            let result = stop(&app, &id, memory_route(action)).await;
            if now < 60 {
                assert_eq!(result.0, 200, "{}", result.1);
                assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
            } else {
                assert_eq!(result, (409, INVALID.into()));
                assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
                let fresh = memory_challenge(&app, action).await;
                assert_eq!(stop(&app, &fresh, memory_route(action)).await.0, 200);
            }
        }
    }
}
#[tokio::test]
async fn memory_stop_and_cancel_races_send_one_command() {
    for action in ["stop", "cancel"] {
        let (_dir, mock, app) = memory_fixture();
        let id = memory_challenge(&app, action).await;
        mock.reads.store(2, Ordering::SeqCst);
        let (a, b) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(
                stop(&app, &id, memory_route(action)),
                stop(&app, &id, memory_route(action))
            )
        })
        .await
        .unwrap();
        let (success, refusal) = if a.0 == 200 { (a, b) } else { (b, a) };
        assert_eq!(success.0, 200, "{}", success.1);
        assert_eq!(refusal, (409, INVALID.into()));
        assert_eq!(mock.commands.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn wall_jumps_preserve_lifetime_replay_and_fresh_stop() {
    for memory in [false, true] {
        for wall in [0, 86400, 172800] {
            let (_dir, mock, app) = if memory { memory_fixture() } else { fixture() };
            mock.clock.1.store(86400, Ordering::SeqCst);
            let used = challenge(&app).await;
            let expires = challenge(&app).await;
            mock.clock.1.store(wall, Ordering::SeqCst);
            assert_eq!(stop(&app, &used, "/api/v1/printers/p/stop").await.0, 200);
            mock.clock.0.store(60, Ordering::SeqCst);
            assert_eq!(
                stop(&app, &expires, "/api/v1/printers/p/stop").await,
                (409, INVALID.into())
            );
            mock.clock.1.store(86400, Ordering::SeqCst);
            for id in [&used, &expires] {
                assert_eq!(
                    stop(&app, id, "/api/v1/printers/p/stop").await,
                    (409, INVALID.into())
                );
            }
            fresh_stop(&app, &mock, 1).await;
        }
    }
}

fn saved_confirmations(root: &std::path::Path) -> String {
    std::fs::read_to_string(root.join("confirmations.json")).unwrap_or_default()
}

#[tokio::test]
async fn restart_requires_fresh_review_after_wall_jump() {
    for wall in [0, 86400, 172800] {
        let (dir, mock, first) = fixture();
        mock.clock.1.store(86400, Ordering::SeqCst);
        // A Stop confirmation stays in memory when its save is slow, and then a restart
        // cannot know it. This test is about a saved one, so ask until one is on disk.
        let id = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let id = challenge(&first).await;
                let saved = saved_confirmations(dir.path());
                if saved.contains(&id) {
                    break id;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        drop(first);
        mock.clock.1.store(wall, Ordering::SeqCst);
        let restarted = app(dir.path(), mock.clone());
        assert_eq!(
            stop(&restarted, &id, "/api/v1/printers/p/stop").await,
            (
                409,
                "The service restarted. Ask for a new confirmation.".into()
            )
        );
        fresh_stop(&restarted, &mock, 0).await;
    }
}

#[tokio::test]
async fn wall_jumps_do_not_extend_header_replay_limit() {
    for wall in [0, 86400, 172800] {
        let (_dir, mock, app) = fixture();
        mock.clock.1.store(86400, Ordering::SeqCst);
        let first = challenge(&app).await;
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            send(
                &app,
                "/api/v1/printers/p/stop",
                json!({"confirmation":first}),
                Some(token)
            )
            .await
            .0,
            200
        );
        mock.clock.1.store(wall, Ordering::SeqCst);
        mock.clock.0.store(599, Ordering::SeqCst);
        let next = challenge(&app).await;
        assert_eq!(
            send(
                &app,
                "/api/v1/printers/p/stop",
                json!({"confirmation":next}),
                Some(token)
            )
            .await,
            (409, INVALID.into())
        );
        mock.clock.0.store(600, Ordering::SeqCst);
        assert_eq!(
            send(
                &app,
                "/api/v1/printers/p/stop",
                json!({"confirmation":next}),
                Some(token)
            )
            .await
            .0,
            200
        );
    }
}

#[tokio::test]
async fn unavailable_confirmation_is_unsent_on_every_machine_route() {
    for path in [
        "/api/v1/printers/p/stop".to_owned(),
        "/api/v1/printers/p/pause".to_owned(),
        "/api/v1/printers/p/resume".to_owned(),
        format!("/api/v1/jobs/{}/start", "b".repeat(32)),
        format!("/api/v1/jobs/{}/cancel", "b".repeat(32)),
    ] {
        let (_dir, mock, app) = fixture();
        assert_eq!(
            stop(&app, &"c".repeat(32), &path).await,
            (409, INVALID.into()),
            "{path}"
        );
        assert_eq!(mock.commands.load(Ordering::SeqCst), 0);
    }
}
