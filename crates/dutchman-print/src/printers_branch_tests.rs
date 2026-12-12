//! Synthetic state and loopback-only regression tests for refusal and reconciliation branches.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::backend::PrinterState;
use axum::{
    extract::{Query, State},
    routing::any,
    Json, Router,
};
use serde_json::json;

fn target() -> Prepared {
    serde_json::from_value(json!({
        "job":{"id":"one","printer":"test","name":"Synthetic","state":"ready","estimate":{},"progress":null,"seconds_left":42},
        "path":"missing.gcode","digest":"synthetic","info":null,"remote":null,
        "attempted":false,"filename":format!("dutchman-{}.gcode", hash(b"one")),"profiles":null
    })).unwrap()
}
fn empty() -> Printers {
    Printers::new(crate::config::Config {
        backend: crate::config::Backend {
            kind: "printers".into(),
            slice: false,
        },
        slicer: None,
        slicers: BTreeMap::new(),
        printers: vec![],
    })
    .unwrap()
}
fn refused<T>(result: Result<T, Error>, message: &str) {
    match result {
        Err(Error::Refused(actual)) => assert_eq!(actual, message),
        _ => panic!("Expected refusal: {message}"),
    }
}

#[tokio::test]
async fn saved_state_errors_preserve_existing_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let backend = empty();
    backend.jobs.lock().await.insert("one".into(), target());
    backend.restore(&path).await.unwrap();
    for bytes in [b"invalid".as_slice(), b"[]", b"null"] {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(
            backend.restore(&path).await.unwrap_err(),
            "Cannot read printer job state."
        );
        assert_eq!(
            backend.tracked("one").await.unwrap().job.state,
            JobState::Ready
        );
    }
    let many: BTreeMap<_, _> = (0..5001).map(|i| (i.to_string(), target())).collect();
    std::fs::write(&path, serde_json::to_vec(&many).unwrap()).unwrap();
    assert_eq!(
        backend.restore(&path).await.unwrap_err(),
        "Too many saved jobs."
    );
    std::fs::write(&path, vec![b' '; (16 << 20) + 1]).unwrap();
    assert_eq!(
        backend.restore(&path).await.unwrap_err(),
        "Cannot read printer job state."
    );
    assert_eq!(
        backend
            .save(&dir.path().join("missing/state"))
            .await
            .unwrap_err(),
        "Cannot save printer jobs."
    );
    assert!(matches!(
        backend.machine("absent").await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        backend.tracked("absent").await,
        Err(Error::NotFound)
    ));
}

#[test]
fn nozzle_metadata_refusals_are_specific() {
    let info = json!({"info":{"nozzle_diameter":0.4}});
    for value in ["NaN", "0", "-1", "0.4,0.6", "oops"] {
        refused(
            check_nozzle(format!("; nozzle_diameter = {value}\n").as_bytes(), &info),
            "Cannot verify the sliced nozzle diameter. Use a single-nozzle PrusaSlicer profile.",
        );
    }
    refused(check_nozzle(b"G1 X0\n", &info), "Sliced nozzle diameter is missing. Export PrusaSlicer text G-code with its settings comments.");
    for info in [Value::Null, json!({"info":{"nozzle_diameter":0}})] {
        refused(check_nozzle(b"; nozzle_diameter = 0.4", &info), "Printer nozzle diameter is unknown. Check the selected printer profile before preparing again.");
    }
    refused(check_nozzle(b"; nozzle_diameter = 0.4\n; nozzle_diameter = 0.6", &info), "Installed nozzle is 0.4 mm; sliced profile requires 0.4 mm. Fit the matching nozzle or slice with the matching profile.");
    check_nozzle(
        b"; nozzle_diameter = 0.4",
        &json!({"profile":{"extruder":{"nozzleDiameter":0.4}}}),
    )
    .unwrap();
}

#[tokio::test]
async fn prusalink_observation_preserves_identity_and_maps_terminal_states() {
    let backend = empty();
    let mut live: Printer = serde_json::from_value(
        json!({"id":"test","name":"Test","model":"Test","state":"printing","controls":[]}),
    )
    .unwrap();
    live.job_id = Some("7".into());
    for (detail, expected) in [
        ("PRINTING", JobState::Printing),
        ("PAUSED", JobState::Paused),
        ("FINISHED", JobState::Done),
        ("STOPPED", JobState::Cancelled),
        ("ERROR", JobState::Failed),
        ("UNKNOWN", JobState::Ready),
    ] {
        let mut p = target();
        p.attempted = true;
        live.job_name = Some(p.filename.clone());
        live.detail = Some(detail.into());
        live.progress = Some(0.5);
        live.seconds_left = Some(12);
        backend.observe_prusalink(&mut p, &live);
        assert_eq!(p.remote.as_deref(), Some("7"));
        assert_eq!(p.job.state, expected);
        assert_eq!(p.job.seconds_left, Some(12));
        let mut p = target();
        p.attempted = true;
        p.remote = Some("other".into());
        backend.observe_prusalink(&mut p, &live);
        assert_eq!(p.job.state, JobState::Ready);
        assert_eq!(p.job.seconds_left, Some(42));
    }
    live.state = PrinterState::Idle;
    live.job_id = None;
    live.job_name = None;
    for (detail, expected) in [
        ("FINISHED", JobState::Done),
        ("STOPPED", JobState::Cancelled),
        ("READY", JobState::Ended),
    ] {
        let mut p = target();
        p.attempted = true;
        p.remote = Some("7".into());
        live.detail = Some(detail.into());
        backend.observe_prusalink(&mut p, &live);
        assert_eq!(p.job.state, expected);
        assert_eq!(p.job.seconds_left, None);
    }
}

struct Mock {
    live: Mutex<Value>,
    requests: Mutex<Vec<String>>,
}
async fn reply(
    State(mock): State<Arc<Mock>>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let action = query.get("a").cloned().unwrap_or_default();
    mock.requests.lock().await.push(action.clone());
    Json(match action.as_str() {
        "listPrinter" => {
            json!([{"slug":"bench","name":"Bench","online":1,"active":true,"job":mock.live.lock().await.clone()}])
        }
        "stateList" => {
            json!({"bench":{"activeExtruder":0,"extruder":[{"tempRead":20,"tempSet":0}],"heatedBed":{"tempRead":20,"tempSet":0}}})
        }
        "listJobs" | "listModels" => json!({"data":[]}),
        _ => json!({}),
    })
}
async fn mock() -> (Printers, Arc<Mock>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mock {
        live: Mutex::new(json!("none")),
        requests: Mutex::new(vec![]),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = empty();
    let printer = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("repetier".into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        api_key: Some(format!("synthetic-{}", std::process::id())),
        slug: Some("bench".into()),
        nozzle_diameter: Some(0.4),
        ..Default::default()
    };
    config.repetier.insert(
        "test".into(),
        Arc::new(crate::repetier::Client::new(printer.clone()).unwrap()),
    );
    config.configs.push(printer);
    config
        .machines
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new().fallback(any(reply)).with_state(state.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (config, state, task)
}

#[tokio::test]
async fn repetier_reconciliation_and_pending_commands_do_not_claim_a_replacement() {
    let (backend, mock, task) = mock().await;
    let mut p = target();
    p.attempted = true;
    p.remote = Some("9".into());
    for cancelling in [false, true] {
        p.job.state = JobState::Printing;
        p.cancelling = cancelling;
        p.job.seconds_left = Some(42);
        backend.reconcile_repetier(&mut p).await.unwrap();
        assert_eq!(
            p.job.state,
            if cancelling {
                JobState::Cancelled
            } else {
                JobState::Ended
            }
        );
        assert_eq!(p.job.seconds_left, None);
    }
    p = target();
    p.attempted = true;
    p.history = json!({"job":9});
    *mock.live.lock().await = json!(p.filename.trim_end_matches(".gcode"));
    backend.reconcile_repetier(&mut p).await.unwrap();
    assert_eq!(p.job.state, JobState::Printing);
    assert!(p.remote.is_some());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend.wait_repetier(&mut p, "start").await.unwrap();
    *mock.live.lock().await = json!("other");
    p.remote = None;
    p.job.state = JobState::Ready;
    backend.publish(&mut p).await.unwrap();
    refused(
        backend.wait_repetier(&mut p, "cancel").await,
        "Live job changed while the command was pending. Read fresh status.",
    );
    refused(
        backend.repetier_control(&mut p, "cancel").await,
        "No matching live job or readiness is unknown. Read fresh status to reconcile the printer.",
    );
    *mock.live.lock().await = json!("none");
    p.remote = Some("9".into());
    p.job.state = JobState::Printing;
    backend.publish(&mut p).await.unwrap();
    refused(
        backend.wait_repetier(&mut p, "cancel").await,
        "The job ended while the command was pending. Read fresh status.",
    );
    assert!(mock
        .requests
        .lock()
        .await
        .iter()
        .all(|a| matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs")));
    task.abort();
}

#[tokio::test]
async fn staged_cleanup_requires_idle_and_owned_name() {
    let (backend, mock, task) = mock().await;
    for (state, filename, staged, live, expected_requests) in [
        (JobState::Ready, "owned", "owned", "none", false),
        (JobState::Cancelled, "owned", "owned", "external", true),
        (
            JobState::Cancelled,
            "foreign.gcode",
            "foreign.gcode",
            "none",
            true,
        ),
        (JobState::Cancelled, "owned", "foreign.gcode", "none", true),
    ] {
        let mut p = target();
        p.job.state = state;
        if filename != "owned" {
            p.filename = filename.into();
        }
        p.staged = Some(if staged == "owned" {
            p.filename.clone()
        } else {
            staged.into()
        });
        *mock.live.lock().await = json!(live);
        mock.requests.lock().await.clear();
        let original = p.staged.clone();
        backend.cleanup_staged(&mut p).await;
        assert_eq!(p.staged, original);
        assert_eq!(!mock.requests.lock().await.is_empty(), expected_requests);
        if state == JobState::Cancelled {
            assert_eq!(p.job.detail.as_deref(),Some("Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."));
        }
        assert!(!mock
            .requests
            .lock()
            .await
            .iter()
            .any(|a| a == "removeModel"));
    }
    let mut p = target();
    p.job.state = JobState::Cancelled;
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.job.detail, None);
    task.abort();
}

#[tokio::test]
async fn repetier_review_and_start_refuse_stale_or_untracked_work() {
    let (backend, mock, task) = mock().await;
    let client = backend.repetier.get("test").unwrap();
    refused(
        backend
            .review_repetier(client, "start", "test", Some("missing"))
            .await,
        "No matching tracked job. Read status to reconcile the printer.",
    );
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend
            .review_repetier(client, "start", "test", Some("one"))
            .await,
        "Start was already attempted. Read status; do not repeat Start.",
    );
    refused(
        backend
            .review_repetier(client, "cancel", "test", Some("one"))
            .await,
        "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
    );
    let mut guard = None;
    refused(backend.start_repetier(&mut p,&mut guard).await,
        "Start was already attempted. Read status to reconcile the intended file and job. Start will not be repeated.");
    p.attempted = false;
    p.job.state = JobState::Cancelled;
    refused(backend.start_repetier(&mut p,&mut guard).await,
        "Start was already attempted. Read status to reconcile the intended file and job. Start will not be repeated.");
    p.job.state = JobState::Ready;
    refused(
        backend.start_repetier(&mut p, &mut guard).await,
        "Printer model, tooling, material, or plate profiles changed. Prepare and review again.",
    );
    p.profiles = backend.profiles("test").unwrap();
    *mock.live.lock().await = json!("external");
    refused(backend.start_repetier(&mut p, &mut guard).await, "Repetier-Server readiness is unknown or the printer is busy. Wait for fresh idle status before starting.");
    *mock.live.lock().await = json!("none");
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend
        .review_repetier(client, "cancel", "test", Some("one"))
        .await
        .unwrap();
    // No profile or file read is needed to cancel an unattempted preparation.
    assert!(mock
        .requests
        .lock()
        .await
        .iter()
        .all(|a| matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs")));
    task.abort();
}

#[tokio::test]
async fn tracked_control_rejects_replaced_and_terminal_records() {
    let backend = empty();
    let mut p = target();
    assert!(matches!(
        backend.validate_control(&p).await,
        Err(Error::NotFound)
    ));
    backend.jobs.lock().await.insert("one".into(), target());
    assert!(matches!(
        backend.validate_control(&p).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        backend.record_cancel(&mut p).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        backend.attempted(&mut p).await,
        Err(Error::NotFound)
    ));
    p = backend.tracked("one").await.unwrap();
    backend.validate_control(&p).await.unwrap();
    let mut newer = p.clone();
    newer.job.state = JobState::Cancelled;
    backend.publish(&mut newer).await.unwrap();
    refused(
        backend.validate_control(&p).await,
        "The tracked job changed. Read fresh status before another action.",
    );
    refused(
        backend.attempted(&mut p).await,
        "Start was already attempted or cancelled. Read status; do not repeat Start.",
    );
}

#[tokio::test]
async fn cleanup_of_absent_owned_model_clears_the_warning_and_stop_is_refused_without_io() {
    let (backend, mock, task) = mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    p.staged = Some(p.filename.clone());
    p.job.detail = Some("previous warning".into());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged, None);
    assert_eq!(p.job.detail, None);
    assert!(mock.requests.lock().await.iter().any(|a| a == "listModels"));
    mock.requests.lock().await.clear();
    refused(
        backend.stop_live("test", "9", "external", None).await,
        crate::repetier::STOP,
    );
    assert!(mock.requests.lock().await.is_empty());
    assert!(matches!(
        backend.stop_live("missing", "9", "external", None).await,
        Err(Error::NotFound)
    ));
    // Terminal cleanup with no configured printer keeps the owned path for manual recovery.
    p.job.printer = "missing".into();
    p.staged = Some(p.filename.clone());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged.as_deref(), Some(p.filename.as_str()));
    assert_eq!(p.job.detail.as_deref(),Some("Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."));
    task.abort();
}

// A small public-API fixture for status, review, and Stop. Every mutation is recorded.
struct PrusaMock {
    detail: Mutex<String>,
    identity: Mutex<Option<u64>>,
    name: String,
    requests: Mutex<Vec<(Method, String)>>,
    delete_code: Mutex<StatusCode>,
}
async fn prusa_reply(
    State(m): State<Arc<PrusaMock>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    m.requests.lock().await.push((method.clone(), path.clone()));
    if method == Method::DELETE {
        let code = *m.delete_code.lock().await;
        if code == StatusCode::NO_CONTENT {
            *m.detail.lock().await = "STOPPED".into();
            *m.identity.lock().await = None;
        }
        return code.into_response();
    }
    Json(match path.as_str() {
        "/api/v1/status" => json!({"printer":{"state":m.detail.lock().await.clone()},"job":m.identity.lock().await.map(|id|json!({"id":id}))}),
        "/api/v1/job" => json!({"id":*m.identity.lock().await,"file":{"display_name":m.name}}),
        "/api/v1/info" => json!({"serial":"synthetic-machine","nozzle_diameter":0.4}),
        "/api/version" => json!({"firmware":"synthetic-version"}),
        _ => json!({}),
    }).into_response()
}
async fn prusa_mock() -> (Printers, Arc<PrusaMock>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let state = Arc::new(PrusaMock {
        detail: Mutex::new("IDLE".into()),
        identity: Mutex::new(None),
        name: target().filename,
        requests: Mutex::new(vec![]),
        delete_code: Mutex::new(StatusCode::NO_CONTENT),
    });
    let p = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("prusalink".into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        api_key: Some(format!("synthetic-{}", std::process::id())),
        printer_profile: Some("Printer".into()),
        print_profile: Some("Print".into()),
        filament_profile: Some("Filament".into()),
        ..Default::default()
    };
    let mut backend = empty();
    backend
        .clients
        .push(Some(Arc::new(Client::new(p.clone()).unwrap())));
    backend.configs.push(p);
    backend
        .machines
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new()
        .fallback(any(prusa_reply))
        .with_state(state.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (backend, state, task)
}

#[tokio::test]
async fn history_and_queue_profiles_return_exact_saved_identity() {
    let (mut backend, _, task) = prusa_mock().await;
    assert!(backend.queue_profile("missing").is_none());
    let (kind, options) = backend.queue_profile("test").unwrap();
    assert_eq!(kind, "prusalink");
    assert_eq!(options.printer_profile.as_deref(), Some("Printer"));
    assert_eq!(options.print_profile.as_deref(), Some("Print"));
    assert_eq!(options.filament_profile.as_deref(), Some("Filament"));
    assert!(options.name.is_none());
    backend.configs[0].kind = None;
    assert_eq!(backend.queue_profile("test").unwrap().0, "unknown");
    assert!(matches!(
        backend.history_file("missing").await,
        Err(Error::NotFound)
    ));
    let mut p = target();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    assert!(matches!(
        backend.history_file("one").await,
        Err(Error::Unavailable)
    ));
    let dir = tempfile::tempdir().unwrap();
    p.path = dir.path().join("owned.gcode");
    std::fs::write(&p.path, b"G1 X0\n").unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    assert_eq!(
        backend.history_file("one").await.unwrap(),
        Some((p.filename, 6))
    );
    task.abort();
}

#[tokio::test]
async fn prusalink_review_refuses_missing_attempted_and_modified_jobs_without_commands() {
    let (backend, m, task) = prusa_mock().await;
    refused(
        backend.review_action("start", "test", None).await,
        "No matching tracked job. Read status to reconcile the printer.",
    );
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Start was already attempted. Read status; do not repeat Start.",
    );
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    p.remote = Some("7".into());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend.review_action("cancel", "test", None).await.unwrap();
    p.remote = Some("8".into());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.review_action("cancel", "test", Some("one")).await,
        "The live job differs from the reviewed job. No command was sent.",
    );
    *m.detail.lock().await = "IDLE".into();
    *m.identity.lock().await = None;
    p.attempted = false;
    let dir = tempfile::tempdir().unwrap();
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, b"; nozzle_diameter = 0.4\n").unwrap();
    backend.jobs.lock().await.insert("one".into(), p);
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Prepared file or printer changed. Prepare and review again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn external_stop_checks_identity_and_refusal_then_confirms_stopped() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    refused(
        backend.stop_live("test", "8", &m.name, None).await,
        "The live job changed. Read fresh status and confirm Stop again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    *m.delete_code.lock().await = StatusCode::CONFLICT;
    refused(
        backend.stop_live("test", "7", &m.name, None).await,
        "Printer refused Stop. Read fresh status before another action.",
    );
    *m.delete_code.lock().await = StatusCode::NO_CONTENT;
    let live = backend.stop_live("test", "7", &m.name, None).await.unwrap();
    assert_eq!(live.state, PrinterState::Idle);
    assert_eq!(live.detail.as_deref(), Some("STOPPED"));
    assert!(live.job_id.is_none());
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, path)| *method == Method::DELETE && path == "/api/v1/job/7")
            .count(),
        2
    );
    task.abort();
}

#[tokio::test]
async fn readiness_transfer_and_unsupported_actions_have_specific_refusals() {
    let (backend, m, task) = prusa_mock().await;
    let mut snapshot = backend.client("test").unwrap().snapshot().await.unwrap();
    for transfer in [json!({"id":1}), json!(false), json!(0)] {
        snapshot.status["transfer"] = transfer;
        refused(ready(&snapshot), "Printer is not idle and ready. Read status and resolve active work or attention before starting.");
    }
    snapshot.status["transfer"] = Value::Null;
    ready(&snapshot).unwrap();
    refused(
        backend.check_action("test", "unsupported"),
        "This printer does not support this action. Choose a supported control.",
    );
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    *m.identity.lock().await = Some(7);
    *m.detail.lock().await = "PRINTING".into();
    p.filename = "replacement.gcode".into();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.wait_prusalink(&mut p, "pause").await,
        "Live job changed while the command was pending. Read fresh status.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}
