//! Synthetic state and loopback-only regression tests for refusal and reconciliation branches.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::backend::PrinterState;
use axum::response::IntoResponse;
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
        cost: None,

        history: Default::default(),
        access: Vec::new(),
        backend: crate::config::Backend {
            kind: "printers".into(),
            slice: false,
        },
        slicer: None,
        slicers: BTreeMap::new(),
        mqtt: None,
        messages: Vec::new(),
        notify: None,
        folders: Vec::new(),
        slicer_upload: Default::default(),
        printers: vec![],
        server: Default::default(),
        projects: Default::default(),
    })
    .unwrap()
}
fn not_sent<T>(result: Result<T, Error>, message: &str) {
    match result {
        Err(Error::NotSent(actual)) => assert_eq!(actual, message),
        Err(other) => panic!("Expected not sent: {message}; got {other:?}"),
        Ok(_) => panic!("Expected not sent: {message}; got success"),
    }
}
fn refused<T>(result: Result<T, Error>, message: &str) {
    match result {
        Err(Error::Refused(actual)) => assert_eq!(actual, message),
        Err(other) => panic!("Expected refusal: {message}; got {other:?}"),
        Ok(_) => panic!("Expected refusal: {message}; got success"),
    }
}

#[tokio::test]
async fn saved_state_errors_preserve_existing_jobs() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        saved_state_errors_preserve_existing_jobs_bounded(),
    )
    .await
    .unwrap();
}
async fn saved_state_errors_preserve_existing_jobs_bounded() {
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
    refused(
        check_nozzle(b"G1 X0\n", &info),
        "Sliced nozzle diameter is missing. Export PrusaSlicer text G-code with its settings comments.",
    );
    for info in [Value::Null, json!({"info":{"nozzle_diameter":0}})] {
        refused(
            check_nozzle(b"; nozzle_diameter = 0.4", &info),
            "Printer nozzle diameter is unknown. Check the selected printer profile before preparing again.",
        );
    }
    refused(
        check_nozzle(b"; nozzle_diameter = 0.4\n; nozzle_diameter = 0.6", &info),
        "Installed nozzle is 0.4 mm; sliced profile requires 0.4 mm. Fit the matching nozzle or slice with the matching profile.",
    );
    check_nozzle(
        b"; nozzle_diameter = 0.4",
        &json!({"profile":{"extruder":{"nozzleDiameter":0.4}}}),
    )
    .unwrap();
}

#[tokio::test]
async fn prusalink_observation_preserves_identity_and_maps_terminal_states() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_observation_preserves_identity_and_maps_terminal_states_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_observation_preserves_identity_and_maps_terminal_states_bounded() {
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
    // The result belongs to another job, so it says nothing about how this one ended.
    live.job_id = Some("8".into());
    live.job_name = Some("other.gcode".into());
    for detail in ["FINISHED", "STOPPED"] {
        let mut p = target();
        p.attempted = true;
        p.remote = Some("7".into());
        live.detail = Some(detail.into());
        backend.observe_prusalink(&mut p, &live);
        assert_eq!(p.job.state, JobState::Ended, "{detail}");
        assert_eq!(p.remote.as_deref(), Some("7"));
    }
}

#[tokio::test]
async fn preparing_a_model_is_checked_against_the_chosen_printer() {
    let (backend, m, task) = octo_mock().await;
    let options = Options {
        plate: Some(1),
        ..Default::default()
    };
    refused(
        backend.check_stl("test", &options),
        "A plate can only be chosen for an already sliced 3MF on a Bambu printer. Leave out the plate number.",
    );
    assert!(matches!(
        backend.check_stl("absent", &options),
        Err(Error::NotFound)
    ));
    assert!(m.requests.lock().await.is_empty());
    task.abort();
}

/// Until a Cancel is confirmed, no other command may use the printer.
#[tokio::test]
async fn octoprint_cancel_keeps_the_printer_until_it_is_confirmed() {
    let (backend, m, task) = octo_mock().await;
    *m.state.lock().await = "Printing".into();
    *m.cancel_completes.lock().await = true;
    let mut p = target();
    p.attempted = true;
    p.remote = Some(format!("local/{}", p.filename));
    p.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    let mut guard = Some(backend.machines["test"].clone().lock_owned().await);
    let job = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        backend.octoprint_control(&mut p, "cancel", &mut guard),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert!(guard.is_some());
    task.abort();
}

struct Mock {
    live_sequence: Mutex<std::collections::VecDeque<Value>>,
    uploaded_size: Mutex<Option<usize>>,
    live: Mutex<Value>,
    requests: Mutex<Vec<String>>,
    queued: Mutex<Value>,
    removal: Mutex<String>,
}
async fn reply(
    State(mock): State<Arc<Mock>>,
    Query(query): Query<BTreeMap<String, String>>,
    _body: Bytes,
) -> Json<Value> {
    let action = query.get("a").cloned().unwrap_or_default();
    mock.requests.lock().await.push(action.clone());
    Json(match action.as_str() {
        "listPrinter" => {
            json!([{"slug":"bench","name":"Bench","online":1,"active":true,"job":mock.live_sequence.lock().await.pop_front().unwrap_or(mock.live.lock().await.clone())}])
        }
        "stateList" => {
            json!({"bench":{"activeExtruder":0,"extruder":[{"tempRead":20,"tempSet":0}],"heatedBed":{"tempRead":20,"tempSet":0}}})
        }
        "listJobs" => json!({"data":mock.queued.lock().await.clone()}),
        "listModels" => match *mock.uploaded_size.lock().await {
            Some(length) => json!({"data":[{"id":42,"name":target().filename,"length":length}]}),
            None => json!({"data":[]}),
        },
        "canUploadGCodeWithSize" => json!({"ok":true}),
        "upload" => {
            *mock.uploaded_size.lock().await = Some(b"; nozzle_diameter = 0.4\n".len());
            json!({})
        }
        "removeJob" => {
            if *mock.removal.lock().await == "remove" {
                *mock.queued.lock().await = json!([]);
            }
            if *mock.removal.lock().await == "start" {
                *mock.live.lock().await = json!(target().filename);
            }
            json!({})
        }
        "stopJob" => json!({"error":"Synthetic refusal"}),
        "version" => {
            json!({"name":if mock.uploaded_size.lock().await.is_some() { "Changed server" } else { "Synthetic server" }})
        }
        "getPrinterConfig" => {
            json!({"general":{"slug":"bench","firmwareName":"Synthetic firmware"},"extruders":[{}],"movement":{"xMin":0,"xMax":200,"yMin":0,"yMax":200,"zMin":0,"zMax":200}})
        }
        _ => json!({}),
    })
}
async fn mock() -> (Printers, Arc<Mock>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mock {
        live_sequence: Mutex::new(Default::default()),
        uploaded_size: Mutex::new(None),
        live: Mutex::new(json!("none")),
        requests: Mutex::new(vec![]),
        queued: Mutex::new(json!([])),
        removal: Mutex::new(String::new()),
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
        printer_profile: Some("Printer".into()),
        print_profile: Some("Print".into()),
        filament_profile: Some("Filament".into()),
        nozzle_diameter: Some(0.4),
        file_setup: Default::default(),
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
    config
        .stop_commands
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new().fallback(any(reply)).with_state(state.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (config, state, task)
}

#[tokio::test]
async fn repetier_reconciliation_and_pending_commands_do_not_claim_a_replacement() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_reconciliation_and_pending_commands_do_not_claim_a_replacement_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_reconciliation_and_pending_commands_do_not_claim_a_replacement_bounded() {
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
    not_sent(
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        staged_cleanup_requires_idle_and_owned_name_bounded(),
    )
    .await
    .unwrap();
}
async fn staged_cleanup_requires_idle_and_owned_name_bounded() {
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
            assert_eq!(
                p.job.detail.as_deref(),
                Some(
                    "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
                )
            );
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_review_and_start_refuse_stale_or_untracked_work_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_review_and_start_refuse_stale_or_untracked_work_bounded() {
    let (backend, mock, task) = mock().await;
    let client = backend.repetier.get("test").unwrap();
    not_sent(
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
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    not_sent(
        backend
            .review_repetier(client, "cancel", "test", Some("one"))
            .await,
        "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
    );
    let mut guard = None;
    refused(
        backend.start_repetier(&mut p, &mut guard).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    p.attempted = false;
    p.job.state = JobState::Cancelled;
    refused(
        backend.start_repetier(&mut p, &mut guard).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    p.job.state = JobState::Ready;
    refused(
        backend.start_repetier(&mut p, &mut guard).await,
        "Printer model, tooling, material, or plate profiles changed. Prepare and review again.",
    );
    p.profiles = backend.profiles("test").unwrap();
    *mock.live.lock().await = json!("external");
    refused(
        backend.start_repetier(&mut p, &mut guard).await,
        "The printer is busy or its readiness is unknown. Check printer status before starting.",
    );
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        tracked_control_rejects_replaced_and_terminal_records_bounded(),
    )
    .await
    .unwrap();
}
async fn tracked_control_rejects_replaced_and_terminal_records_bounded() {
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
    not_sent(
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        cleanup_of_absent_owned_model_clears_the_warning_and_stop_is_refused_without_io_bounded(),
    )
    .await
    .unwrap();
}
async fn cleanup_of_absent_owned_model_clears_the_warning_and_stop_is_refused_without_io_bounded() {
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
    not_sent(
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
    assert_eq!(
        p.job.detail.as_deref(),
        Some(
            "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
        )
    );
    task.abort();
}

#[tokio::test]
async fn staged_binary_gcode_is_removed_by_its_own_name() {
    let (backend, mock, task) = prusa_mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    p.filename = format!("dutchman-{}.bgcode", hash(b"one"));
    let path = format!("/api/v1/files/usb/{}", p.filename);
    p.staged = Some(path.clone());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged, None);
    assert!(mock.requests.lock().await.contains(&(Method::DELETE, path)));
    task.abort();
}

// A small public-API fixture for status, review, and Stop. Every mutation is recorded.
struct PrusaMock {
    after_status: Mutex<Option<String>>,
    nozzle: Mutex<Value>,
    stage_upload: Mutex<bool>,
    dispatch: Mutex<bool>,
    upload_mode: Mutex<String>,
    uploaded: Mutex<Option<usize>>,
    detail: Mutex<String>,
    identity: Mutex<Option<u64>>,
    name: String,
    requests: Mutex<Vec<(Method, String)>>,
    delete_code: Mutex<StatusCode>,
    after_delete: Mutex<Option<(String, Option<u64>)>>,
}
async fn prusa_reply(
    State(m): State<Arc<PrusaMock>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    m.requests.lock().await.push((method.clone(), path.clone()));
    let body = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    if *m.stage_upload.lock().await {
        if method == Method::PUT {
            return StatusCode::CREATED.into_response();
        }
        if path == "/api/v1/storage" {
            return Json(json!({"storage_list":[{"path":"/usb/","name":"usb","available":true,"read_only":false,"free_space":1000000}]})).into_response();
        }
        if path.starts_with("/api/v1/files/") && method == Method::GET {
            return Json(json!({"type":"MODEL","size":30,"display_name":target().filename}))
                .into_response();
        }
    }
    if *m.dispatch.lock().await && path.starts_with("/api/v1/files/") {
        if method == Method::PUT {
            assert_eq!(body.len(), 30);
            return StatusCode::CREATED.into_response();
        }
        if method == Method::POST {
            *m.detail.lock().await = "PRINTING".into();
            *m.identity.lock().await = Some(7);
            return StatusCode::NO_CONTENT.into_response();
        }
        return Json(json!({"type":"PRINT_FILE","size":30,"display_name":target().filename}))
            .into_response();
    }
    let mode = m.upload_mode.lock().await.clone();
    if path.starts_with("/api/v1/files/") && !mode.is_empty() {
        if method == Method::PUT {
            if mode == "cleanup" {
                return StatusCode::CONFLICT.into_response();
            }
            *m.uploaded.lock().await = Some(body.len());
            return StatusCode::CREATED.into_response();
        }
        if method == Method::POST {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if method == Method::GET {
            return Json(json!({"type":"PRINT_FILE", "size":*m.uploaded.lock().await, "display_name":m.name})).into_response();
        }
    }
    if method == Method::PUT && (path.ends_with("/pause") || path.ends_with("/resume")) {
        let code = *m.delete_code.lock().await;
        if code == StatusCode::NO_CONTENT {
            *m.detail.lock().await = if path.ends_with("/pause") {
                "PAUSED"
            } else {
                "PRINTING"
            }
            .into();
        }
        return code.into_response();
    }
    if method == Method::DELETE {
        let code = *m.delete_code.lock().await;
        if code == StatusCode::NO_CONTENT {
            let (detail, identity) = m
                .after_delete
                .lock()
                .await
                .clone()
                .unwrap_or(("STOPPED".into(), None));
            *m.detail.lock().await = detail;
            *m.identity.lock().await = identity;
        }
        return code.into_response();
    }
    if path.starts_with("/other/") {
        return Json(json!({"printer":{"state":"FINISHED"}})).into_response();
    }
    if path == "/api/v1/status" {
        let detail = m.detail.lock().await.clone();
        if let Some(next) = m.after_status.lock().await.take() {
            *m.detail.lock().await = next;
        }
        return Json(json!({"printer":{"state":detail},"job":m.identity.lock().await.map(|id|json!({"id":id}))})).into_response();
    }
    Json(match path.as_str() {
        "/api/v1/status" => json!({"printer":{"state":m.detail.lock().await.clone()},"job":m.identity.lock().await.map(|id|json!({"id":id}))}),
        "/api/v1/job" => json!({"id":*m.identity.lock().await,"file":{"display_name":m.name}}),
        "/api/v1/storage" => json!({"storage_list":[{"path":"/usb/","available":true,"read_only":false,"free_space":1000000}]}),
        "/api/v1/info" => json!({"serial":if mode == "identity" && m.uploaded.lock().await.is_some() { "changed-machine" } else { "synthetic-machine" },"nozzle_diameter":m.nozzle.lock().await.clone()}),
        "/api/version" => json!({"firmware":"synthetic-version"}),
        _ => json!({}),
    }).into_response()
}
async fn prusa_mock() -> (Printers, Arc<PrusaMock>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let state = Arc::new(PrusaMock {
        after_status: Mutex::new(None),
        nozzle: Mutex::new(json!(0.4)),
        stage_upload: Mutex::new(false),
        dispatch: Mutex::new(false),
        upload_mode: Mutex::new(String::new()),
        uploaded: Mutex::new(None),
        detail: Mutex::new("IDLE".into()),
        identity: Mutex::new(None),
        name: target().filename,
        requests: Mutex::new(vec![]),
        delete_code: Mutex::new(StatusCode::NO_CONTENT),
        after_delete: Mutex::new(None),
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
    backend
        .stop_commands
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        history_and_queue_profiles_return_exact_saved_identity_bounded(),
    )
    .await
    .unwrap();
}
async fn history_and_queue_profiles_return_exact_saved_identity_bounded() {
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_review_refuses_missing_attempted_and_modified_jobs_without_commands_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_review_refuses_missing_attempted_and_modified_jobs_without_commands_bounded() {
    let (backend, m, task) = prusa_mock().await;
    not_sent(
        backend.review_action("start", "test", None).await,
        "No matching tracked job. Read status to reconcile the printer.",
    );
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    p.remote = Some("7".into());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend.review_action("cancel", "test", None).await.unwrap();
    p.remote = Some("8".into());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    not_sent(
        backend.review_action("cancel", "test", Some("one")).await,
        "The live job differs from the reviewed job. Read fresh status and confirm again.",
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        external_stop_checks_identity_and_refusal_then_confirms_stopped_bounded(),
    )
    .await
    .unwrap();
}
async fn external_stop_checks_identity_and_refusal_then_confirms_stopped_bounded() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    not_sent(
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
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        readiness_transfer_and_unsupported_actions_have_specific_refusals_bounded(),
    )
    .await
    .unwrap();
}
async fn readiness_transfer_and_unsupported_actions_have_specific_refusals_bounded() {
    let (backend, m, task) = prusa_mock().await;
    let mut snapshot = backend.client("test").unwrap().snapshot().await.unwrap();
    for transfer in [json!({"id":1}), json!(false), json!(0)] {
        snapshot.status["transfer"] = transfer;
        refused(
            ready(&snapshot),
            "Printer is not idle and ready. Read status and resolve active work or attention before starting.",
        );
    }
    snapshot.status["transfer"] = Value::Null;
    ready(&snapshot).unwrap();
    not_sent(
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

#[tokio::test]
async fn recovered_stop_binds_the_preparation_before_cancel() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        recovered_stop_binds_the_preparation_before_cancel_bounded(),
    )
    .await
    .unwrap();
}
async fn recovered_stop_binds_the_preparation_before_cancel_bounded() {
    for state in ["PRINTING", "PAUSED"] {
        let (backend, m, task) = prusa_mock().await;
        *m.detail.lock().await = state.into();
        *m.identity.lock().await = Some(7);
        let mut p = target();
        p.attempted = true;
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.stop_live("test", "7", &m.name, None).await.unwrap();
        assert_eq!(result.state, PrinterState::Idle);
        assert_eq!(result.detail.as_deref(), Some("STOPPED"));
        let saved = backend.tracked("one").await.unwrap();
        assert_eq!(saved.remote.as_deref(), Some("7"));
        assert_eq!(saved.job.state, JobState::Cancelled);
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|(method, _)| *method != Method::GET)
                .cloned()
                .collect::<Vec<_>>(),
            vec![(Method::DELETE, "/api/v1/job/7".into())]
        );
        task.abort();
    }
}

#[tokio::test]
async fn pending_stop_refuses_replacement_or_timeout_without_resending() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        pending_stop_refuses_replacement_or_timeout_without_resending_bounded(),
    )
    .await
    .unwrap();
}
async fn pending_stop_refuses_replacement_or_timeout_without_resending_bounded() {
    for replacement in [true, false] {
        let (backend, m, task) = prusa_mock().await;
        *m.detail.lock().await = "PRINTING".into();
        *m.identity.lock().await = Some(7);
        *m.after_delete.lock().await =
            Some(("PRINTING".into(), Some(if replacement { 8 } else { 7 })));
        refused(
            tokio::time::timeout(
                std::time::Duration::from_secs(60),
                backend.stop_live("test", "7", &m.name, None),
            )
            .await
            .unwrap(),
            if replacement {
                "Live job changed while Stop was pending. Read fresh status."
            } else {
                "Stop is not confirmed after waiting. Read fresh status; do not repeat the command."
            },
        );
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|(method, _)| *method != Method::GET)
                .cloned()
                .collect::<Vec<_>>(),
            vec![(Method::DELETE, "/api/v1/job/7".into())]
        );
        task.abort();
    }
}

#[tokio::test]
async fn cleanup_rejects_invalid_storage_and_failed_delete() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        cleanup_rejects_invalid_storage_and_failed_delete_bounded(),
    )
    .await
    .unwrap();
}
async fn cleanup_rejects_invalid_storage_and_failed_delete_bounded() {
    let (backend, m, task) = prusa_mock().await;
    for storage in ["", "bad.storage", "usb"] {
        let mut p = target();
        p.job.state = JobState::Cancelled;
        p.staged = Some(format!("/api/v1/files/{storage}/{}", p.filename));
        *m.delete_code.lock().await = StatusCode::INTERNAL_SERVER_ERROR;
        m.requests.lock().await.clear();
        let staged = p.staged.clone();
        backend.cleanup_staged(&mut p).await;
        assert_eq!(p.staged, staged);
        assert_eq!(
            p.job.detail.as_deref(),
            Some(
                "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
            )
        );
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|(method, _)| *method == Method::DELETE)
                .count(),
            usize::from(storage == "usb")
        );
    }
    task.abort();
}

#[tokio::test]
async fn repetier_fallback_identity_and_queue_removal_race_are_explicit() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_fallback_identity_and_queue_removal_race_are_explicit_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_fallback_identity_and_queue_removal_race_are_explicit_bounded() {
    let (backend, m, task) = mock().await;
    let mut p = target();
    p.attempted = true;
    *m.live.lock().await = json!(p.filename);
    backend.reconcile_repetier(&mut p).await.unwrap();
    assert_eq!(p.remote.as_deref(), Some(p.filename.as_str()));
    assert_eq!(p.job.state, JobState::Printing);
    *m.queued.lock().await = json!([{"id":9,"name":p.filename}]);
    backend.reconcile_repetier(&mut p).await.unwrap();
    assert_eq!(p.remote.as_deref(), Some("9"));
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend
        .review_repetier(
            backend.repetier.get("test").unwrap(),
            "cancel",
            "test",
            None,
        )
        .await
        .unwrap();
    for started in [false, true] {
        let mut p = target();
        p.attempted = true;
        p.history = json!({"job":9});
        *m.live.lock().await = json!("none");
        *m.queued.lock().await = json!([{"id":9,"name":p.filename}]);
        *m.removal.lock().await = if started { "start" } else { "" }.into();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        m.requests.lock().await.clear();
        refused(
            backend.repetier_control(&mut p, "cancel").await,
            if started {
                "The queued job started while its removal was pending. Read fresh status before another action."
            } else {
                "Removing the queued job is not confirmed. Read fresh status before another action."
            },
        );
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|a| !matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs"))
                .cloned()
                .collect::<Vec<_>>(),
            vec!["removeJob"]
        );
    }
    task.abort();
}

#[tokio::test]
async fn repetier_start_detects_changed_review_and_bytes_before_upload() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_start_detects_changed_review_and_bytes_before_upload_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_start_detects_changed_review_and_bytes_before_upload_bounded() {
    let (backend, m, task) = mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, b"; nozzle_diameter = 0.4\n").unwrap();
    p.profiles = backend.profiles("test").unwrap();
    refused(
        backend.start_repetier(&mut p, &mut None).await,
        "Server, machine configuration, build volume, or tooling changed. Prepare and review again.",
    );
    p.info = backend
        .repetier
        .get("test")
        .unwrap()
        .review()
        .await
        .unwrap();
    refused(
        backend.start_repetier(&mut p, &mut None).await,
        "Prepared file changed. Prepare and review the job again.",
    );
    assert!(m.requests.lock().await.iter().all(|a| matches!(
        a.as_str(),
        "listPrinter" | "stateList" | "listJobs" | "version" | "getPrinterConfig"
    )));
    task.abort();
}

#[tokio::test]
async fn duet_start_rejects_consumed_attempt_and_changed_profiles_without_io() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_start_rejects_consumed_attempt_and_changed_profiles_without_io_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_start_rejects_consumed_attempt_and_changed_profiles_without_io_bounded() {
    let (backend, m, task) = mock().await;
    let mut p = target();
    p.attempted = true;
    refused(
        backend.start_duet(&mut p, &mut None).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    p.attempted = false;
    refused(
        backend.start_duet(&mut p, &mut None).await,
        "Printer model, tooling, material, or plate profiles changed. Prepare and review again.",
    );
    assert!(m.requests.lock().await.is_empty());
    task.abort();
}

#[tokio::test]
async fn repetier_cancel_refusal_is_returned_without_retry() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_cancel_refusal_is_returned_without_retry_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_cancel_refusal_is_returned_without_retry_bounded() {
    let (backend, m, task) = mock().await;
    let mut p = target();
    p.attempted = true;
    *m.live.lock().await = json!(p.filename);
    backend.reconcile_repetier(&mut p).await.unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.repetier_control(&mut p, "cancel").await,
        "Repetier-Server refused the request. Read fresh status before another action.",
    );
    assert!(p.cancelling);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|a| !matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs"))
            .cloned()
            .collect::<Vec<_>>(),
        vec!["stopJob"]
    );
    task.abort();
}

#[tokio::test]
async fn repetier_unconfirmed_start_waits_and_never_sends_a_command() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_unconfirmed_start_waits_and_never_sends_a_command_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_unconfirmed_start_waits_and_never_sends_a_command_bounded() {
    let (backend, m, task) = mock().await;
    let mut p = target();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.wait_repetier(&mut p, "start").await,
        "Repetier-Server command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command.",
    );
    assert_eq!(p.job.state, JobState::Ready);
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|a| matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs")));
    task.abort();
}

struct OctoMock {
    upload_defect: Mutex<Option<String>>,
    uploaded: Mutex<bool>,
    stored: Mutex<Option<Value>>,
    dispatch: Mutex<bool>,
    history_missing_outcome: Mutex<bool>,
    cancel_completes: Mutex<bool>,
    history_date: Mutex<u64>,
    file: Mutex<Option<Value>>,
    command_refused: Mutex<bool>,
    state: Mutex<String>,
    requests: Mutex<Vec<Method>>,
}
async fn octo_reply(
    State(m): State<Arc<OctoMock>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    m.requests.lock().await.push(method.clone());
    let _body = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .unwrap();
    if let Some(defect) = m.upload_defect.lock().await.clone() {
        if method == Method::DELETE {
            return StatusCode::NO_CONTENT.into_response();
        }
        if path == "/api/files/local" && method == Method::POST {
            *m.uploaded.lock().await = true;
            return (StatusCode::CREATED, Json(json!({"done":true}))).into_response();
        }
        if path.starts_with("/api/files/local/") {
            if method == Method::POST {
                let mut file = json!({"name":target().filename,"path":target().filename,"origin":"local","size":30});
                if defect == "selected_identity" {
                    file["name"] = json!("other.gcode");
                }
                if defect == "selected_path" {
                    file["path"] = json!("other.gcode");
                }
                if defect == "selected_size" {
                    file["size"] = json!(999);
                }
                *m.file.lock().await = Some(file);
                return StatusCode::NO_CONTENT.into_response();
            }
            if !*m.uploaded.lock().await {
                return StatusCode::NOT_FOUND.into_response();
            }
            let mut file = json!({"name":target().filename,"path":target().filename,"origin":"local","type":"machinecode","size":30});
            if defect == "origin" {
                file["origin"] = json!("sdcard");
            }
            if defect == "type" {
                file["type"] = json!("model");
            }
            if defect == "size" {
                file["size"] = json!(999);
            }
            return Json(file).into_response();
        }
    }
    if *m.dispatch.lock().await {
        if method == Method::POST {
            if path == "/api/files/local" {
                *m.uploaded.lock().await = true;
                return (StatusCode::CREATED, Json(json!({"done":true}))).into_response();
            }
            if path == "/api/job" {
                *m.state.lock().await = "Printing".into();
            }
            return StatusCode::NO_CONTENT.into_response();
        }
        if path.starts_with("/api/files/local/") {
            if !*m.uploaded.lock().await {
                return StatusCode::NOT_FOUND.into_response();
            }
            return Json(json!({"name":target().filename,"path":target().filename,
                "origin":"local","type":"machinecode","size":30}))
            .into_response();
        }
    }
    if method != Method::GET && *m.command_refused.lock().await {
        return StatusCode::CONFLICT.into_response();
    }
    if method == Method::POST && *m.cancel_completes.lock().await {
        *m.state.lock().await = "Operational".into();
        *m.history_date.lock().await = 2;
        return StatusCode::NO_CONTENT.into_response();
    }
    let state = m.state.lock().await.clone();
    if path.starts_with("/api/files/local/") {
        if let Some(file) = m.stored.lock().await.clone() {
            return Json(file).into_response();
        }
    }
    let inconsistent = state == "Inconsistent";
    let state = if inconsistent {
        "Printing".to_owned()
    } else {
        state
    };
    Json(match path.as_str() {
        "/api/connection" => {
            json!({"current":{"state":state,"port":"SYNTHETIC","baudrate":115200,"printerProfile":"test"}})
        }
        "/api/printer" => {
            json!({"state":{"text":if inconsistent { "Operational" } else { state.as_str() },"flags":{"operational":true,"printing":state=="Printing","paused":state=="Paused","pausing":false,"cancelling":false,"error":false,"ready":state=="Operational","closedOrError":false}}})
        }
        "/api/job" => {
            json!({"state":state,"job":{"file":m.file.lock().await.clone().unwrap_or_else(|| json!({"name":target().filename,"path":target().filename,"origin":"local"}))}})
        }
        "/api/printerprofiles" => {
            json!({"profiles":{"test":{"id":"test","volume":{"width":180,"depth":180,"height":180},"extruder":{"count":1,"nozzleDiameter":0.4}}}})
        }
        "/api/version" => json!({"server":"synthetic"}),
        "/api/files" => json!({"files":[]}),
        p if p.starts_with("/api/files/local/") && *m.cancel_completes.lock().await => json!({
            "name":target().filename,"path":target().filename,"origin":"local",
            "prints":{"last":{"date":*m.history_date.lock().await,"success": if *m.history_missing_outcome.lock().await { Value::Null } else { json!(false) }}}
        }),
        _ => json!({}),
    }).into_response()
}
async fn octo_mock() -> (Printers, Arc<OctoMock>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = Arc::new(OctoMock {
        upload_defect: Mutex::new(None),
        uploaded: Mutex::new(false),
        stored: Mutex::new(None),
        dispatch: Mutex::new(false),
        history_missing_outcome: Mutex::new(false),
        cancel_completes: Mutex::new(false),
        history_date: Mutex::new(1),
        file: Mutex::new(None),
        command_refused: Mutex::new(false),
        state: Mutex::new("Operational".into()),
        requests: Mutex::new(vec![]),
    });
    let mut backend = empty();
    let p = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("octoprint".into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        api_key: Some(format!("synthetic-{}", std::process::id())),
        printer_profile: Some("Printer".into()),
        print_profile: Some("Print".into()),
        filament_profile: Some("Filament".into()),
        ..Default::default()
    };
    backend.octoprint.insert(
        "test".into(),
        Arc::new(crate::octoprint::Client::new(p.clone()).unwrap()),
    );
    backend.configs.push(p);
    backend
        .machines
        .insert("test".into(), Arc::new(Mutex::new(())));
    backend
        .stop_commands
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new()
        .fallback(any(octo_reply))
        .with_state(m.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (backend, m, task)
}

#[tokio::test]
async fn octoprint_review_and_start_validate_saved_identity_before_any_mutation() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_review_and_start_validate_saved_identity_before_any_mutation_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_review_and_start_validate_saved_identity_before_any_mutation_bounded() {
    let (backend, m, task) = octo_mock().await;
    not_sent(
        backend.review_action("start", "test", Some("absent")).await,
        "No matching tracked job. Read status to reconcile the printer.",
    );
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    not_sent(
        backend.review_action("cancel", "test", Some("one")).await,
        "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
    );
    p.attempted = false;
    let dir = tempfile::tempdir().unwrap();
    p.path = dir.path().join("job.gcode");
    let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
    std::fs::write(&p.path, bytes).unwrap();
    let client = backend.octoprint.get("test").unwrap();
    let live = client.snapshot().await.unwrap();
    p.info = client.review(&live).await.unwrap();
    p.profiles = backend.profiles("test").unwrap();
    for variant in 0..3 {
        let mut changed = p.clone();
        changed.digest = hash(bytes);
        match variant {
            0 => changed.digest = "different".into(),
            1 => changed.info = Value::Null,
            _ => changed.profiles = Value::Null,
        }
        backend.jobs.lock().await.insert("one".into(), changed);
        refused(
            backend.review_action("start", "test", Some("one")).await,
            "Prepared file or printer changed. Prepare and review again.",
        );
    }
    refused(
        backend.start_octoprint(&mut p, &mut None).await,
        "Prepared file changed. Prepare and review the job again.",
    );
    p.digest = hash(bytes);
    refused(
        backend.start_octoprint(&mut p, &mut None).await,
        "OctoPrint staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage.",
    );
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    *m.state.lock().await = "Printing".into();
    refused(
        backend.wait_octoprint(&mut p, "pause").await,
        "OctoPrint command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn consumed_starts_and_profile_changes_are_rejected_before_network_access() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        consumed_starts_and_profile_changes_are_rejected_before_network_access_bounded(),
    )
    .await
    .unwrap();
}
async fn consumed_starts_and_profile_changes_are_rejected_before_network_access_bounded() {
    let (backend, m, task) = prusa_mock().await;
    for kind in ["prusa", "octo", "moon"] {
        let mut p = target();
        p.attempted = true;
        let result = match kind {
            "octo" => backend.start_octoprint(&mut p, &mut None).await,
            "moon" => backend.start_moonraker(&mut p, &mut None).await,
            _ => backend.start_job(&mut p, &mut None).await,
        };
        refused(
            result,
            "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
        );
        p.attempted = false;
        let result = match kind {
            "octo" => backend.start_octoprint(&mut p, &mut None).await,
            "moon" => backend.start_moonraker(&mut p, &mut None).await,
            _ => backend.start_job(&mut p, &mut None).await,
        };
        refused(
            result,
            "Printer model, tooling, material, or plate profiles changed. Prepare and review again.",
        );
    }
    assert!(m.requests.lock().await.is_empty());
    task.abort();
}

#[tokio::test]
async fn prusalink_control_requires_live_job_transition_and_acceptance() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_control_requires_live_job_transition_and_acceptance_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_control_requires_live_job_transition_and_acceptance_bounded() {
    let (backend, m, task) = prusa_mock().await;
    let mut p = target();
    not_sent(
        backend.control_job(&mut p, "pause", &mut None).await,
        "No live job is reported. Read status to reconcile it.",
    );
    p.attempted = true;
    p.remote = Some("7".into());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    *m.identity.lock().await = Some(7);
    *m.detail.lock().await = "PAUSED".into();
    not_sent(
        backend.control_job(&mut p, "pause", &mut None).await,
        "Printer readiness is unknown or this transition is unavailable. Read fresh status.",
    );
    *m.detail.lock().await = "PRINTING".into();
    *m.delete_code.lock().await = StatusCode::CONFLICT;
    refused(
        backend.control_job(&mut p, "cancel", &mut None).await,
        "Printer refused the job command. Read status before another action.",
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, _)| *method != Method::GET)
            .count(),
        1
    );
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.wait_prusalink(&mut p, "pause").await,
        "PrusaLink command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command.",
    );
    task.abort();
}

#[tokio::test]
async fn octoprint_idle_reconciliation_refuses_unverified_stored_identity() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_idle_reconciliation_refuses_unverified_stored_identity_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_idle_reconciliation_refuses_unverified_stored_identity_bounded() {
    let (backend, m, task) = octo_mock().await;
    let mut p = target();
    p.attempted = true;
    p.remote = Some(format!("local/{}", p.filename));
    p.job.state = JobState::Printing;
    refused(
        backend.reconcile_octoprint(&mut p).await,
        "Stored file identity differs from the tracked job. Read fresh status.",
    );
    assert_eq!(p.job.state, JobState::Printing);
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn prusalink_review_checks_machine_and_profiles_even_with_identical_bytes() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_review_checks_machine_and_profiles_even_with_identical_bytes_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_review_checks_machine_and_profiles_even_with_identical_bytes_bounded() {
    let (mut backend, m, task) = prusa_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    let bytes = b"; nozzle_diameter = 0.4\n";
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, bytes).unwrap();
    p.digest = hash(bytes);
    p.info = backend
        .review_info(backend.client("test").unwrap())
        .await
        .unwrap();
    p.profiles = backend.profiles("test").unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend
        .review_action("start", "test", Some("one"))
        .await
        .unwrap();
    let mut changed = p.clone();
    changed.info = Value::Null;
    backend.jobs.lock().await.insert("one".into(), changed);
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Prepared file or printer changed. Prepare and review again.",
    );
    backend.jobs.lock().await.insert("one".into(), p);
    backend.configs[0].print_profile = Some("Other".into());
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
async fn cancelling_an_already_cancelled_job_returns_the_saved_outcome_without_io() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        cancelling_an_already_cancelled_job_returns_the_saved_outcome_without_io_bounded(),
    )
    .await
    .unwrap();
}
async fn cancelling_an_already_cancelled_job_returns_the_saved_outcome_without_io_bounded() {
    let (backend, m, task) = prusa_mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    backend.jobs.lock().await.insert("one".into(), p);
    assert_eq!(
        backend.cancel("one").await.unwrap().state,
        JobState::Cancelled
    );
    assert!(m.requests.lock().await.is_empty());
    task.abort();
}

struct DuetDispatchMock {
    snapshots: Mutex<std::collections::VecDeque<Value>>,
    command_mode: Mutex<String>,
    model: Mutex<Value>,
    uploaded: Mutex<Option<usize>>,
    requests: Mutex<Vec<(Method, String)>>,
}
async fn duet_dispatch_reply(
    State(m): State<Arc<DuetDispatchMock>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    m.requests.lock().await.push((method.clone(), path.clone()));
    let Query(query) =
        Query::<std::collections::BTreeMap<String, String>>::try_from_uri(request.uri()).unwrap();
    let bytes = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .unwrap();
    Json(match path.as_str() {
        "/rr_connect" => json!({"err":0}),
        "/rr_model" => {
            let key = query.get("key").unwrap();
            json!({"key":key,"result":m.model.lock().await.pointer(&format!("/{}", key.replace('.', "/"))).cloned()})
        }
        "/rr_gcode" => {
            let _reply = m.command_mode.lock().await;
            m.model.lock().await["state"]["status"] = json!(if query.get("gcode").is_some_and(|code| code == "M25") { "paused" } else { "processing" });
            json!({"buff":200})
        }
        "/machine/connect" => json!({"sessionKey":format!("synthetic-{}", std::process::id())}),
        "/machine/model" => m
            .snapshots
            .lock()
            .await
            .pop_front()
            .unwrap_or(m.model.lock().await.clone()),
        "/machine/directory/0:/gcodes" => match *m.uploaded.lock().await {
            Some(size) => json!([{"name":target().filename,"type":"f","size":size}]),
            None => json!([]),
        },
        p if p.starts_with("/machine/fileinfo/") => json!({"size":*m.uploaded.lock().await}),
        p if p.starts_with("/machine/file/") && method == Method::PUT => {
            *m.uploaded.lock().await = Some(bytes.len());
            m.model.lock().await["boards"][0]["firmwareVersion"] = json!("changed");
            return StatusCode::CREATED.into_response();
        }
        "/machine/code" => {
            let mode = m.command_mode.lock().await.clone();
            if mode == "lost" {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            let mut model = m.model.lock().await;
            model["state"]["status"] = json!(if mode == "ended" {
                "idle"
            } else if bytes.starts_with(b"M25") {
                "paused"
            } else {
                "processing"
            });
            return StatusCode::OK.into_response();
        }
        _ => json!({}),
    })
    .into_response()
}
async fn duet_dispatch_mock() -> (Printers, Arc<DuetDispatchMock>, tokio::task::JoinHandle<()>) {
    duet_dispatch_mock_kind("duet-sbc").await
}
async fn duet_dispatch_mock_kind(
    kind: &str,
) -> (Printers, Arc<DuetDispatchMock>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = Arc::new(DuetDispatchMock {
        snapshots: Mutex::new(Default::default()),
        command_mode: Mutex::new(String::new()),
        model: Mutex::new(json!({
            "state":{"status":"idle"},"job":{},"heat":{},
            "tools":[{"number":0,"extruders":[0],"heaters":[0]}],
            "boards":[{"name":"Synthetic","firmwareVersion":"1"}],
            "network":{"name":"Synthetic"},
            "move":{"axes":[{"letter":"X","min":0,"max":200},{"letter":"Y","min":0,"max":200},{"letter":"Z","min":0,"max":200}]}
        })),
        uploaded: Mutex::new(None),
        requests: Mutex::new(vec![]),
    });
    let mut backend = empty();
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some(kind.into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        printer_profile: Some("Printer".into()),
        print_profile: Some("Print".into()),
        filament_profile: Some("Filament".into()),
        nozzle_diameter: Some(0.4),
        file_setup: Default::default(),
        ..Default::default()
    };
    backend.duet.insert(
        "test".into(),
        Arc::new(crate::duet::Client::new(config.clone()).unwrap()),
    );
    backend.configs.push(config);
    backend
        .machines
        .insert("test".into(), Arc::new(Mutex::new(())));
    backend
        .stop_commands
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new()
        .fallback(any(duet_dispatch_reply))
        .with_state(m.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (backend, m, task)
}

#[tokio::test]
async fn duet_dispatch_checks_bytes_and_machine_after_upload_without_starting() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_dispatch_checks_bytes_and_machine_after_upload_without_starting_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_dispatch_checks_bytes_and_machine_after_upload_without_starting_bounded() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    p.path = dir.path().join("job.gcode");
    let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
    std::fs::write(&p.path, bytes).unwrap();
    p.profiles = backend.profiles("test").unwrap();
    p.info = backend.duet.get("test").unwrap().review().await.unwrap();
    refused(
        backend.start_duet(&mut p, &mut None).await,
        "Prepared file changed. Prepare and review the job again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    p.digest = hash(bytes);
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.start_duet(&mut p, &mut None).await,
        "Machine configuration changed during upload. Prepare and review again.",
    );
    assert!(!p.attempted);
    assert_eq!(p.staged.as_deref(), Some(p.filename.as_str()));
    assert!(!m
        .requests
        .lock()
        .await
        .iter()
        .any(|(_, path)| path == "/machine/code"));
    task.abort();
}

#[tokio::test]
async fn duet_dispatch_review_pause_resume_and_replaced_stop() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_dispatch_review_pause_resume_and_replaced_stop_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_dispatch_review_pause_resume_and_replaced_stop_bounded() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.attempted = true;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.review_action("start", "test", Some("one")).await,
        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
    );
    let identity = crate::duet::staged_path(&p.filename);
    {
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":identity}});
    }
    for (action, expected) in [("pause", JobState::Paused), ("resume", JobState::Printing)] {
        let result = backend
            .duet_control(&mut p, action, &mut None)
            .await
            .unwrap();
        assert_eq!(result.state, expected);
        assert_eq!(p.remote.as_deref(), Some(identity.as_str()));
    }
    let commands = m
        .requests
        .lock()
        .await
        .iter()
        .filter(|(_, p)| p == "/machine/code")
        .count();
    assert_eq!(commands, 2);
    not_sent(
        backend
            .stop_duet(
                backend.duet.get("test").unwrap(),
                "0:/gcodes/replacement.gcode",
                "replacement.gcode",
            )
            .await,
        "The live job changed. Confirm Stop again.",
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, p)| p == "/machine/code")
            .count(),
        commands
    );
    task.abort();
}

#[path = "../tests/helpers/lost_after_pause.rs"]
mod lost_after_pause;

#[tokio::test]
async fn duet_stop_that_loses_the_printer_after_its_pause_says_the_pause_was_sent() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let identity = "0:/gcodes/external.gcode";
    {
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":identity}});
    }
    let mut config = backend.configs[0].clone();
    let mut relay = lost_after_pause::Relay::new(config.url.as_deref().unwrap()).await;
    config.url = Some(relay.url.clone());
    let client = crate::duet::Client::new(config).unwrap();
    // Called without the Stop budget, which would give the same answer by itself.
    refused(
        backend.stop_duet(&client, identity, "external.gcode").await,
        crate::stop_deadline::PAUSE_SENT,
    );
    relay.reconnect().await;
    let commands = m.requests.lock().await;
    assert_eq!(
        commands
            .iter()
            .filter(|(_, p)| p == "/machine/code")
            .count(),
        1
    );
    drop(commands);
    task.abort();
}

#[tokio::test]
async fn octoprint_dispatch_cleanup_rejects_a_different_staged_name() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_dispatch_cleanup_rejects_a_different_staged_name_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_dispatch_cleanup_rejects_a_different_staged_name_bounded() {
    let (backend, m, task) = octo_mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    p.staged = Some("other.gcode".into());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged.as_deref(), Some("other.gcode"));
    assert_eq!(
        p.job.detail.as_deref(),
        Some(
            "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
        )
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn dispatch_checks_default_control_and_missing_status_tasks() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        dispatch_checks_default_control_and_missing_status_tasks_bounded(),
    )
    .await
    .unwrap();
}
async fn dispatch_checks_default_control_and_missing_status_tasks_bounded() {
    let (backend, m, task) = mock().await;
    not_sent(
        backend.check_action("test", "unknown"),
        "This printer does not support this action. Choose a supported control.",
    );
    assert!(backend.check_control("test").is_ok());
    backend.clear("test").await.unwrap();
    assert!(m.requests.lock().await.is_empty());
    task.abort();
    let mut backend = empty();
    backend.configs.push(crate::config::Printer {
        id: "test".into(),
        ..Default::default()
    });
    assert!(matches!(backend.printers().await, Err(Error::Unavailable)));
}

#[tokio::test]
async fn octoprint_dispatch_refused_command_is_not_repeated_and_replacement_is_refused() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_dispatch_refused_command_is_not_repeated_and_replacement_is_refused_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_dispatch_refused_command_is_not_repeated_and_replacement_is_refused_bounded() {
    let (backend, m, task) = octo_mock().await;
    *m.state.lock().await = "Printing".into();
    *m.command_refused.lock().await = true;
    let mut p = target();
    p.attempted = true;
    p.remote = Some(format!("local/{}", p.filename));
    p.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.octoprint_control(&mut p, "pause", &mut None).await,
        "OctoPrint refused the command. Read fresh status before another action.",
    );
    assert_eq!(p.job.state, JobState::Printing);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|method| **method == Method::POST)
            .count(),
        1
    );
    *m.file.lock().await =
        Some(json!({"name":"replacement.gcode","path":"replacement.gcode","origin":"local"}));
    refused(
        backend.wait_octoprint(&mut p, "pause").await,
        "Live file changed while the command was pending. Read fresh status to reconcile the job.",
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|method| **method == Method::POST)
            .count(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn dispatch_reconciliation_reports_checkpoint_failure() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        dispatch_reconciliation_reports_checkpoint_failure_bounded(),
    )
    .await
    .unwrap();
}
async fn dispatch_reconciliation_reports_checkpoint_failure_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let backend = empty().with_store(dir.path().join("missing/state"));
    assert_eq!(
        backend.reconcile_all().await.unwrap_err(),
        Error::Unavailable.to_string()
    );
}

#[tokio::test]
async fn monitoring_dispatch_preserves_each_backends_specific_refusal() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        monitoring_dispatch_preserves_each_backends_specific_refusal_bounded(),
    )
    .await
    .unwrap();
}
async fn monitoring_dispatch_preserves_each_backends_specific_refusal_bounded() {
    for kind in ["snapmaker-2", "snapmaker-j1", "elegoo-sdcp"] {
        let mut backend = empty();
        let config = crate::config::Printer {
            id: "test".into(),
            name: "Test".into(),
            model: "Test".into(),
            kind: Some(kind.into()),
            host: Some("127.0.0.1".into()),
            profile: (kind == "elegoo-sdcp").then(|| "centauri".into()),
            ..Default::default()
        };
        let message = if kind == "elegoo-sdcp" {
            let client = Arc::new(crate::elegoo_sdcp::Client::new(config.clone()).unwrap());
            let Error::NotSent(message) = client.refusal("pause") else {
                panic!("Expected monitoring refusal")
            };
            backend.sdcp.insert("test".into(), client);
            message
        } else {
            let client = Arc::new(crate::snapmaker::Client::new(config.clone()).unwrap());
            let message = if kind == "snapmaker-2" {
                crate::snapmaker::MONITORING_2
            } else {
                crate::snapmaker::MONITORING_J1
            };
            backend.snapmaker.insert("test".into(), client);
            message.to_owned()
        };
        backend.configs.push(config);
        let mut tracked = target();
        backend
            .jobs
            .lock()
            .await
            .insert("one".into(), tracked.clone());
        backend.reconcile_job(&mut tracked).await.unwrap();
        assert_eq!(tracked.job.state, JobState::Ready);
        not_sent(
            backend
                .dispatch_control(&mut target(), "pause", &mut None)
                .await,
            &message,
        );
        not_sent(backend.check_control("test"), &message);
        not_sent(
            backend
                .prepare("one", Path::new("missing.3mf"), "test", Options::default())
                .await,
            &message,
        );
    }
}

#[tokio::test]
async fn duet_cleanup_keeps_mismatched_path_and_offline_status_is_reported() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_cleanup_keeps_mismatched_path_and_offline_status_is_reported_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_cleanup_keeps_mismatched_path_and_offline_status_is_reported_bounded() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    p.staged = Some("another.gcode".into());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged.as_deref(), Some("another.gcode"));
    assert_eq!(
        p.job.detail.as_deref(),
        Some(
            "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
        )
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    // A syntactically invalid model is an unavailable observation, not a printer fault.
    *m.model.lock().await = json!({});
    assert_eq!(
        backend.printer("test").await.unwrap().state,
        PrinterState::Offline
    );
    let printers = backend.printers().await.unwrap();
    assert_eq!(printers.len(), 1);
    assert_eq!(printers[0].state, PrinterState::Offline);
    task.abort();
}

#[tokio::test]
async fn duet_cancel_accepts_terminal_observation_during_pause_and_never_sends_stop() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_cancel_accepts_terminal_observation_during_pause_and_never_sends_stop_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_cancel_accepts_terminal_observation_during_pause_and_never_sends_stop_bounded() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.attempted = true;
    p.job.state = JobState::Printing;
    let identity = crate::duet::staged_path(&p.filename);
    p.remote = Some(identity.clone());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    {
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":identity}});
    }
    *m.command_mode.lock().await = "ended".into();
    assert_eq!(
        backend
            .duet_control(&mut p, "cancel", &mut None)
            .await
            .unwrap()
            .state,
        JobState::Cancelled
    );
    assert!(p.cancelling);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn duet_lost_command_reply_reconciles_without_retry() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        duet_lost_command_reply_reconciles_without_retry_bounded(),
    )
    .await
    .unwrap();
}
async fn duet_lost_command_reply_reconciles_without_retry_bounded() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.attempted = true;
    p.job.state = JobState::Printing;
    let identity = crate::duet::staged_path(&p.filename);
    p.remote = Some(identity.clone());
    backend.jobs.lock().await.insert("one".into(), p.clone());
    {
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":identity}});
    }
    *m.command_mode.lock().await = "lost".into();
    refused(
        backend.duet_control(&mut p, "pause", &mut None).await,
        "Duet command reply was lost. Read fresh status to reconcile the job; the command will not be repeated.",
    );
    assert_eq!(p.job.state, JobState::Printing);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        1
    );
    assert_eq!(m.requests.lock().await.last().unwrap().1, "/machine/model");
    task.abort();
}

#[tokio::test]
async fn stop_recovers_unbound_preparation_in_both_active_states() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        stop_recovers_unbound_preparation_in_both_active_states_bounded(),
    )
    .await
    .unwrap();
}
async fn stop_recovers_unbound_preparation_in_both_active_states_bounded() {
    for detail in ["PRINTING", "PAUSED"] {
        let (backend, m, task) = prusa_mock().await;
        let mut p = target();
        p.attempted = true;
        let filename = p.filename.clone();
        backend.jobs.lock().await.insert("one".into(), p);
        *m.identity.lock().await = Some(7);
        *m.detail.lock().await = detail.into();
        let live = backend
            .stop_live("test", "7", &filename, None)
            .await
            .unwrap();
        assert_eq!(live.state, PrinterState::Idle);
        assert_eq!(live.detail.as_deref(), Some("STOPPED"));
        let jobs = backend.jobs.lock().await;
        let saved = jobs.get("one").unwrap();
        assert_eq!(saved.remote.as_deref(), Some("7"));
        assert_eq!(saved.job.state, JobState::Cancelled);
        // PrusaLink confirms cancellation from STOPPED for this execution;
        // it does not use the cancellation-intent flag of other backends.
        assert!(!saved.cancelling);
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|(method, _)| *method != Method::GET)
                .cloned()
                .collect::<Vec<_>>(),
            vec![(Method::DELETE, "/api/v1/job/7".into())]
        );
        task.abort();
    }
}

#[tokio::test]
async fn prepare_reports_missing_slicer_executable_after_read_only_review() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prepare_reports_missing_slicer_executable_after_read_only_review_bounded(),
    )
    .await
    .unwrap();
}
async fn prepare_reports_missing_slicer_executable_after_read_only_review_bounded() {
    let (mut backend, m, task) = octo_mock().await;
    let dir = tempfile::tempdir().unwrap();
    backend.slicers.insert(
        "test".into(),
        crate::slicer::Config {
            kind: "prusaslicer".into(),
            path: Some(dir.path().join("missing-slicer")),
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 30,
        },
    );
    match backend
        .prepare("one", Path::new("missing.3mf"), "test", Options::default())
        .await
    {
        Err(Error::Failed(message)) => assert_eq!(
            message,
            "Cannot find the slicer. Set slicer.path to its executable."
        ),
        other => panic!("Expected executable error, got {other:?}"),
    }
    assert!(backend.jobs.lock().await.is_empty());
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn octoprint_stop_binds_a_filename_only_preparation_before_cancelling() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_stop_binds_a_filename_only_preparation_before_cancelling_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_stop_binds_a_filename_only_preparation_before_cancelling_bounded() {
    for state in ["Printing", "Paused"] {
        let (backend, m, task) = octo_mock().await;
        let mut p = target();
        p.attempted = true;
        let name = p.filename.clone();
        let identity = format!("local/{name}");
        backend.jobs.lock().await.insert("one".into(), p);
        *m.state.lock().await = state.into();
        *m.cancel_completes.lock().await = true;
        assert_eq!(
            backend
                .stop_live("test", &identity, &name, Some(&name))
                .await
                .unwrap()
                .state,
            PrinterState::Idle
        );
        let jobs = backend.jobs.lock().await;
        let saved = jobs.get("one").unwrap();
        assert_eq!(saved.remote.as_deref(), Some(identity.as_str()));
        assert_eq!(saved.job.state, JobState::Cancelled);
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|method| **method == Method::POST)
                .count(),
            1
        );
        task.abort();
    }
}

#[tokio::test]
async fn repetier_upload_configuration_change_preserves_staging_without_starting() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        repetier_upload_configuration_change_preserves_staging_without_starting_bounded(),
    )
    .await
    .unwrap();
}
async fn repetier_upload_configuration_change_preserves_staging_without_starting_bounded() {
    let (backend, m, task) = mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    let bytes = b"; nozzle_diameter = 0.4\n";
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, bytes).unwrap();
    p.digest = hash(bytes);
    p.profiles = backend.profiles("test").unwrap();
    p.info = backend
        .repetier
        .get("test")
        .unwrap()
        .review()
        .await
        .unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.start_repetier(&mut p, &mut None).await,
        "Machine configuration changed during upload. Prepare and review again.",
    );
    assert!(!p.attempted);
    assert_eq!(p.staged.as_deref(), Some(p.filename.as_str()));
    assert_eq!(p.history, json!({"model":42}));
    let requests = m.requests.lock().await;
    assert_eq!(
        requests.iter().filter(|a| a.as_str() == "upload").count(),
        1
    );
    assert!(!requests
        .iter()
        .any(|a| matches!(a.as_str(), "copyModel" | "startJob" | "stopJob")));
    task.abort();
}

// Stop mutation fixtures: an OctoPrint mock that sequences job replies and history across cancel.
struct StopOctoMock {
    slow: std::sync::atomic::AtomicBool,
    jobs: Mutex<std::collections::VecDeque<Value>>,
    history: Mutex<Value>,
    after_cancel: Mutex<Option<(String, Value)>>,
    state: Mutex<String>,
    requests: Mutex<Vec<Method>>,
}
async fn stop_octo_reply(
    State(m): State<Arc<StopOctoMock>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    m.requests.lock().await.push(request.method().clone());
    let path = request.uri().path().to_owned();
    let command = request.method() == Method::POST;
    let _ = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    if m.slow.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
    if command && path == "/api/job" {
        if let Some((state, history)) = m.after_cancel.lock().await.clone() {
            *m.state.lock().await = state;
            *m.history.lock().await = history;
        }
        return StatusCode::NO_CONTENT.into_response();
    }
    let state = m.state.lock().await.clone();
    if path.starts_with("/api/files/local/") {
        return Json(json!({"prints":{"last":m.history.lock().await.clone()}})).into_response();
    }
    if path == "/api/job" && !command {
        let mut jobs = m.jobs.lock().await;
        if jobs.len() > 1 {
            return Json(jobs.pop_front().unwrap()).into_response();
        }
        if let Some(job) = jobs.front() {
            return Json(job.clone()).into_response();
        }
    }
    Json(match path.as_str() {
        "/api/connection" => {
            json!({"current":{"state":state,"port":"SYNTHETIC","baudrate":115200,"printerProfile":"test"}})
        }
        "/api/printer" => {
            json!({"state":{"text":state,"flags":{"operational":true,"printing":state=="Printing","paused":state=="Paused","pausing":false,"cancelling":false,"error":false,"ready":state=="Operational","closedOrError":false}}})
        }
        "/api/job" => {
            json!({"state":state,"job":{"file":{"name":target().filename,"path":target().filename,"origin":"local"}}})
        }
        "/api/printerprofiles" => {
            json!({"profiles":{"test":{"id":"test","volume":{"width":180,"depth":180,"height":180},"extruder":{"count":1,"nozzleDiameter":0.4}}}})
        }
        "/api/version" => json!({"server":"synthetic"}),
        "/api/files" => json!({"files":[]}),
        _ => json!({}),
    }).into_response()
}
async fn stop_octo_mock() -> (Printers, Arc<StopOctoMock>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = Arc::new(StopOctoMock {
        slow: std::sync::atomic::AtomicBool::new(false),
        jobs: Mutex::new(std::collections::VecDeque::new()),
        history: Mutex::new(json!({"date":10,"success":false})),
        after_cancel: Mutex::new(None),
        state: Mutex::new("Operational".into()),
        requests: Mutex::new(vec![]),
    });
    let mut backend = empty();
    let p = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("octoprint".into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        api_key: Some(format!("synthetic-{}", std::process::id())),
        printer_profile: Some("Printer".into()),
        print_profile: Some("Print".into()),
        filament_profile: Some("Filament".into()),
        ..Default::default()
    };
    backend.octoprint.insert(
        "test".into(),
        Arc::new(crate::octoprint::Client::new(p.clone()).unwrap()),
    );
    backend.configs.push(p);
    backend
        .machines
        .insert("test".into(), Arc::new(Mutex::new(())));
    backend
        .stop_commands
        .insert("test".into(), Arc::new(Mutex::new(())));
    let app = Router::new()
        .fallback(any(stop_octo_reply))
        .with_state(m.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (backend, m, task)
}

// Each case changes only one component of the reviewed execution.
#[tokio::test]
async fn stop_rejects_each_stale_component_without_sending() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        stop_rejects_each_stale_component_without_sending_bounded(),
    )
    .await
    .unwrap();
}
async fn stop_rejects_each_stale_component_without_sending_bounded() {
    for (identity, name, path) in [("7", "wrong", None), ("7", "", Some("wrong"))] {
        let (backend, m, task) = prusa_mock().await;
        *m.detail.lock().await = "PRINTING".into();
        *m.identity.lock().await = Some(7);
        let name = if name.is_empty() { &m.name } else { name };
        not_sent(
            backend.stop_live("test", identity, name, path).await,
            "The live job changed. Read fresh status and confirm Stop again.",
        );
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|(method, _)| *method == Method::GET));
        task.abort();
    }
}

#[tokio::test]
async fn stop_does_not_bind_a_different_prepared_filename() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        stop_does_not_bind_a_different_prepared_filename_bounded(),
    )
    .await
    .unwrap();
}
async fn stop_does_not_bind_a_different_prepared_filename_bounded() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    let mut p = target();
    p.attempted = true;
    p.filename = "different.gcode".into();
    backend.jobs.lock().await.insert("one".into(), p);
    backend.stop_live("test", "7", &m.name, None).await.unwrap();
    let saved = backend.tracked("one").await.unwrap();
    assert_eq!(saved.remote, None);
    assert_eq!(saved.job.state, JobState::Ready);
    task.abort();
}

fn octo_job(name: &str, path: &str, origin: &str) -> Value {
    json!({"state":"Printing","job":{"file":{"name":name,"path":path,"origin":origin}}})
}

#[tokio::test]
async fn octoprint_stop_rechecks_each_component_before_cancel() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_stop_rechecks_each_component_before_cancel_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_stop_rechecks_each_component_before_cancel_bounded() {
    for component in ["name", "path", "origin"] {
        let (backend, m, task) = stop_octo_mock().await;
        *m.state.lock().await = "Printing".into();
        let initial = octo_job("external.gcode", "external.gcode", "local");
        let changed = octo_job(
            if component == "name" {
                "other"
            } else {
                "external.gcode"
            },
            if component == "path" {
                "other"
            } else {
                "external.gcode"
            },
            if component == "origin" {
                "sdcard"
            } else {
                "local"
            },
        );
        *m.jobs.lock().await = [initial, changed].into();
        not_sent(
            backend
                .stop_live(
                    "test",
                    "local/external.gcode",
                    "external.gcode",
                    Some("external.gcode"),
                )
                .await,
            "The live job changed. Confirm Stop again.",
        );
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|method| *method == Method::GET));
        task.abort();
    }
}

#[tokio::test]
async fn octoprint_stop_requires_new_failed_history_and_idle() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        octoprint_stop_requires_new_failed_history_and_idle_bounded(),
    )
    .await
    .unwrap();
}
async fn octoprint_stop_requires_new_failed_history_and_idle_bounded() {
    // Real-time exception: reconciliation interleaves repeated loopback HTTP reads
    // with the 25-second observation window. Auto-advancing paused time can expire
    // an HTTP read before the mock responds; retain the full safety assertion.
    // Each case owns its printer and server, so the real windows can overlap.
    let case = |(state, date, success, confirmed): (&'static str, u64, bool, bool)| async move {
        let (backend, m, task) = stop_octo_mock().await;
        *m.state.lock().await = "Printing".into();
        *m.after_cancel.lock().await = Some((state.into(), json!({"date":date,"success":success})));
        let name = target().filename;
        let id = format!("local/{name}");
        let started = tokio::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            backend.stop_live("test", &id, &name, Some(&name)),
        )
        .await
        .unwrap();
        if confirmed {
            assert_eq!(result.unwrap().state, PrinterState::Idle);
        } else {
            refused(
                result,
                "Stop is not confirmed after waiting. Read fresh status; do not repeat the command.",
            );
            assert!(started.elapsed() >= std::time::Duration::from_secs(25));
        }
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|method| **method == Method::POST)
                .count(),
            1
        );
        task.abort();
    };
    futures_util::future::join_all(
        [
            ("Operational", 11, false, true),
            ("Operational", 10, false, false),
            ("Operational", 9, false, false),
            ("Operational", 11, true, false),
            ("Printing", 11, false, false),
        ]
        .map(case),
    )
    .await;
}

struct StopMoon {
    phase: Mutex<usize>,
    scenario: &'static str,
    commands: Mutex<usize>,
}
async fn stop_moon_reply(
    State(m): State<Arc<StopMoon>>,
    request: axum::extract::Request,
) -> Json<Value> {
    let path = request.uri().path().to_owned();
    let _ = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    let mut phase = m.phase.lock().await;
    if path == "/printer/print/cancel" {
        *m.commands.lock().await += 1;
        *phase = 2;
        return Json(json!({"result":"ok"}));
    }
    let changed = *phase > 0;
    let post = *phase == 2;
    let id = if changed && m.scenario == "identity" {
        "B"
    } else {
        "A"
    };
    let name = if changed && m.scenario == "name" {
        "other.gcode"
    } else {
        "external.gcode"
    };
    let status = if post {
        if m.scenario == "history" {
            "completed"
        } else {
            "cancelled"
        }
    } else if changed && m.scenario == "fresh_history" {
        "completed"
    } else {
        "in_progress"
    };
    let result = match path.as_str() {
        "/server/info" => json!({"klippy_connected":true,"klippy_state":"ready"}),
        "/printer/objects/list" => json!({"objects":["webhooks","print_stats","virtual_sdcard"]}),
        "/printer/objects/query" => json!({"eventtime":1,"status":{
            "webhooks":{"state":"ready"},
            "print_stats":{"state":if post && m.scenario != "active" {"cancelled"} else {"printing"},"filename":name},
            "virtual_sdcard":{"is_active":!post || m.scenario == "active"}
        }}),
        "/server/history/list" => json!({"jobs":[]}),
        "/server/files/metadata" => json!({"filename":name,"job_id":id}),
        "/server/history/job" => {
            let value = json!({"job":{"filename":name,"job_id":id,"status":status}});
            if *phase == 0 {
                *phase = 1;
            }
            value
        }
        _ => json!({}),
    };
    Json(json!({"result":result}))
}

#[tokio::test]
async fn moonraker_stop_checks_fresh_execution_and_terminal_evidence() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        moonraker_stop_checks_fresh_execution_and_terminal_evidence_bounded(),
    )
    .await
    .unwrap();
}
async fn moonraker_stop_checks_fresh_execution_and_terminal_evidence_bounded() {
    // Each case owns its printer and server, so the real reconciliation windows overlap.
    let case = |scenario: &'static str| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = Arc::new(StopMoon {
            phase: Mutex::new(0),
            scenario,
            commands: Mutex::new(0),
        });
        let mut backend = empty();
        let p = crate::config::Printer {
            id: "test".into(),
            name: "Test".into(),
            model: "Test".into(),
            kind: Some("moonraker".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            ..Default::default()
        };
        backend.moonraker.insert(
            "test".into(),
            Arc::new(crate::moonraker::Client::new(p.clone()).unwrap()),
        );
        backend.configs.push(p);
        backend
            .machines
            .insert("test".into(), Arc::new(Mutex::new(())));
        backend
            .stop_commands
            .insert("test".into(), Arc::new(Mutex::new(())));
        let app = Router::new()
            .fallback(any(stop_moon_reply))
            .with_state(m.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            backend.stop_live("test", "A", "external.gcode", None),
        )
        .await
        .unwrap();
        if matches!(scenario, "identity" | "name" | "fresh_history") {
            not_sent(result, "The live job changed. Confirm Stop again.");
            assert_eq!(*m.commands.lock().await, 0);
        } else if scenario == "confirmed" {
            assert_eq!(result.unwrap().state, PrinterState::Idle);
            assert_eq!(*m.commands.lock().await, 1);
        } else {
            refused(
                result,
                "Stop is not confirmed after waiting. Read fresh status; do not repeat the command.",
            );
            assert_eq!(*m.commands.lock().await, 1);
        }
        task.abort();
    };
    futures_util::future::join_all(
        [
            "identity",
            "name",
            "fresh_history",
            "history",
            "active",
            "confirmed",
        ]
        .map(case),
    )
    .await;
}

#[tokio::test]
async fn prusalink_stop_idle_without_stopped_evidence_times_out() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_stop_idle_without_stopped_evidence_times_out_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_stop_idle_without_stopped_evidence_times_out_bounded() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    *m.after_delete.lock().await = Some(("IDLE".into(), Some(7)));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        backend.stop_live("test", "7", &m.name, None),
    )
    .await
    .unwrap();
    refused(
        result,
        "Stop is not confirmed after waiting. Read fresh status; do not repeat the command.",
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, _)| *method == Method::DELETE)
            .count(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn stop_does_not_rebind_a_preparation_with_another_remote() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        stop_does_not_rebind_a_preparation_with_another_remote_bounded(),
    )
    .await
    .unwrap();
}
async fn stop_does_not_rebind_a_preparation_with_another_remote_bounded() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    let mut p = target();
    p.attempted = true;
    p.remote = Some("8".into());
    backend.jobs.lock().await.insert("one".into(), p);
    // Keep terminal reconciliation out of this binding check.
    *m.delete_code.lock().await = StatusCode::CONFLICT;
    refused(
        backend.stop_live("test", "7", &m.name, None).await,
        "Printer refused Stop. Read fresh status before another action.",
    );
    let saved = backend.tracked("one").await.unwrap();
    assert_eq!(saved.remote.as_deref(), Some("8"));
    assert_eq!(saved.job.state, JobState::Ready);
    task.abort();
}

#[tokio::test]
async fn recovered_model_stop_binds_trimmed_name_and_preserves_live_state_on_refusal() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        recovered_model_stop_binds_trimmed_name_and_preserves_live_state_on_refusal_bounded(),
    )
    .await
    .unwrap();
}
async fn recovered_model_stop_binds_trimmed_name_and_preserves_live_state_on_refusal_bounded() {
    for (detail, expected) in [
        ("PAUSED", JobState::Paused),
        ("PRINTING", JobState::Printing),
    ] {
        let (backend, m, task) = prusa_mock().await;
        *m.detail.lock().await = detail.into();
        *m.identity.lock().await = Some(7);
        let mut p = target();
        p.attempted = true;
        p.filename = format!("{}.gcode.3mf", m.name);
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend.stop_live("test", "7", &m.name, None).await,
            "The live job differs from the reviewed job. Read fresh status and confirm again.",
        );
        let saved = backend.tracked("one").await.unwrap();
        assert_eq!(saved.remote.as_deref(), Some("7"));
        assert_eq!(saved.job.state, expected);
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|(method, _)| *method == Method::GET));
        task.abort();
    }
}

#[tokio::test]
async fn prusalink_stop_rejects_stopped_replacement_identity() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        prusalink_stop_rejects_stopped_replacement_identity_bounded(),
    )
    .await
    .unwrap();
}
async fn prusalink_stop_rejects_stopped_replacement_identity_bounded() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    *m.after_delete.lock().await = Some(("STOPPED".into(), Some(8)));
    refused(
        backend.stop_live("test", "7", &m.name, None).await,
        "Live job changed while Stop was pending. Read fresh status.",
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, _)| *method == Method::DELETE)
            .count(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn duet_reconcile_requires_attempt_active_state_and_file_evidence() {
    let (backend, m, task) = duet_dispatch_mock().await;
    for (attempted, state, status, own, last, expected) in [
        (
            false,
            JobState::Ready,
            "processing",
            true,
            false,
            JobState::Ready,
        ),
        (
            true,
            JobState::Done,
            "processing",
            true,
            false,
            JobState::Done,
        ),
        (
            true,
            JobState::Ready,
            "processing",
            false,
            false,
            JobState::Ready,
        ),
        (
            true,
            JobState::Ready,
            "halted",
            false,
            false,
            JobState::Ready,
        ),
        (true, JobState::Ready, "idle", true, true, JobState::Ready),
        (true, JobState::Ready, "idle", false, true, JobState::Ended),
    ] {
        let mut p = target();
        p.attempted = attempted;
        p.job.state = state;
        let ours = crate::duet::staged_path(&p.filename);
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!(status);
        model["job"] = json!({"file":{"fileName":if own {ours.as_str()} else {"0:/gcodes/foreign.gcode"}}, "lastFileName":if last {ours.as_str()} else {""}});
        drop(model);
        backend.reconcile_duet(&mut p).await.unwrap();
        assert_eq!(
            p.job.state, expected,
            "{attempted} {state:?} {status} {own} {last}"
        );
    }
    task.abort();
}

#[tokio::test]
async fn duet_pending_requires_matching_file_and_state() {
    let (backend, m, task) = duet_dispatch_mock().await;
    for action in ["pause", "resume", "start"] {
        for state in [JobState::Printing, JobState::Paused, JobState::Ready] {
            let mut p = target();
            p.attempted = true;
            p.job.state = state;
            backend.jobs.lock().await.insert("one".into(), p.clone());
            let mut model = m.model.lock().await;
            model["state"]["status"] = json!(if action == "pause" {
                "paused"
            } else {
                "processing"
            });
            model["job"] = json!({"file":{"fileName":"0:/gcodes/foreign.gcode"}});
            drop(model);
            refused(
                backend.wait_duet(&mut p, action).await,
                "Live job changed while the command was pending. Read fresh status.",
            );
        }
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(_, path)| path != "/machine/code"));
    task.abort();
}

#[tokio::test]
async fn duet_stop_waits_through_both_pending_boundaries() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let identity = "0:/gcodes/external.gcode";
    let base = m.model.lock().await.clone();
    for status in ["processing", "processing", "paused", "paused", "idle"] {
        let mut model = base.clone();
        model["state"]["status"] = json!(status);
        model["job"] = json!({"file":{"fileName":identity},"lastFileName":identity});
        m.snapshots.lock().await.push_back(model);
    }
    backend
        .stop_duet(
            backend.duet.get("test").unwrap(),
            identity,
            "external.gcode",
        )
        .await
        .unwrap();
    assert!(m.snapshots.lock().await.is_empty());
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        2
    );
    task.abort();
}

#[tokio::test]
async fn repetier_reconcile_preserves_unattempted_and_terminal_jobs() {
    let (backend, m, task) = mock().await;
    for (attempted, state) in [(false, JobState::Ready), (true, JobState::Done)] {
        let mut p = target();
        p.attempted = attempted;
        p.job.state = state;
        *m.live.lock().await = json!(p.filename);
        backend.reconcile_repetier(&mut p).await.unwrap();
        assert_eq!(p.job.state, state);
        assert_eq!(p.remote, None);
    }
    task.abort();
}

#[tokio::test]
async fn repetier_cancel_requires_a_tracked_running_or_exact_queued_job() {
    let (backend, m, task) = mock().await;
    for (attempted, state, remote, live, id, name) in [
        (false, JobState::Ready, None, "ours", 9, "ours"),
        (false, JobState::Printing, Some("9"), "ours", 9, "ours"),
        (true, JobState::Done, Some("9"), "ours", 9, "ours"),
        (false, JobState::Ready, None, "none", 9, "ours"),
        (true, JobState::Done, None, "none", 9, "ours"),
        (true, JobState::Ready, None, "none", 10, "ours"),
        (true, JobState::Ready, None, "none", 9, "foreign"),
    ] {
        let mut p = target();
        p.attempted = attempted;
        p.job.state = state;
        p.remote = remote.map(str::to_owned);
        p.history = json!({"job":9});
        *m.live.lock().await = json!(if live == "ours" {
            p.filename.as_str()
        } else {
            live
        });
        *m.queued.lock().await =
            json!([{"id":id,"name":if name == "ours" {p.filename.as_str()} else {name}}]);
        backend.jobs.lock().await.insert("one".into(), p.clone());
        not_sent(
            backend.repetier_control(&mut p, "cancel").await,
            "No matching live job or readiness is unknown. Read fresh status to reconcile the printer.",
        );
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|a| matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs")));
    task.abort();
}

#[tokio::test]
async fn duet_control_refuses_independent_tracking_mismatches() {
    let (backend, m, task) = duet_dispatch_mock().await;
    for (attempted, state, remote) in [
        (false, JobState::Printing, true),
        (true, JobState::Done, true),
        (false, JobState::Printing, false),
    ] {
        let mut p = target();
        p.attempted = attempted;
        p.job.state = state;
        let ours = crate::duet::staged_path(&p.filename);
        p.remote = remote.then(|| ours.clone());
        m.model.lock().await["state"]["status"] = json!("processing");
        m.model.lock().await["job"] = json!({"file":{"fileName":ours}});
        backend.jobs.lock().await.insert("one".into(), p.clone());
        not_sent(
            backend.duet_control(&mut p, "pause", &mut None).await,
            "No matching live job or readiness is unknown. Read fresh status to reconcile the printer.",
        );
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(_, p)| p != "/machine/code"));
    task.abort();
}

#[tokio::test]
async fn duet_stop_refuses_each_independent_live_identity_mismatch() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let identity = "0:/gcodes/external.gcode";
    for (file, name, status) in [
        ("0:/other/external.gcode", "external.gcode", "processing"),
        (identity, "foreign.gcode", "processing"),
        (identity, "external.gcode", "idle"),
    ] {
        m.model.lock().await["state"]["status"] = json!(status);
        m.model.lock().await["job"] = json!({"file":{"fileName":file}});
        not_sent(
            backend
                .stop_duet(backend.duet.get("test").unwrap(), identity, name)
                .await,
            "The live job changed. Confirm Stop again.",
        );
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(_, p)| p != "/machine/code"));
    task.abort();
}

#[tokio::test]
async fn repetier_review_requires_all_running_evidence() {
    let (backend, m, task) = mock().await;
    let client = backend.repetier.get("test").unwrap();
    for (remote, live) in [(None, "ours"), (Some("9"), "none"), (Some("9"), "foreign")] {
        let mut p = target();
        p.attempted = true;
        p.remote = remote.map(str::to_owned);
        *m.live.lock().await = json!(if live == "ours" {
            p.filename.as_str()
        } else {
            live
        });
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend
                .review_repetier(client, "cancel", "test", Some("one"))
                .await,
            "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
        );
    }
    task.abort();
}

#[tokio::test]
async fn repetier_review_fallback_requires_printer_and_nonempty_matching_remote() {
    let (backend, m, task) = mock().await;
    let client = backend.repetier.get("test").unwrap();
    for (printer, remote, live) in [
        ("other", Some("9"), "ours"),
        ("test", None, "none"),
        ("test", Some("8"), "ours"),
    ] {
        let mut p = target();
        p.job.printer = printer.into();
        p.remote = remote.map(str::to_owned);
        *m.queued.lock().await = json!([{ "id":9, "name":p.filename }]);
        *m.live.lock().await = json!(if live == "ours" {
            p.filename.as_str()
        } else {
            live
        });
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend
                .review_repetier(client, "cancel", "test", None)
                .await,
            "No matching tracked job. Read status to reconcile the printer.",
        );
    }
    task.abort();
}

#[tokio::test]
async fn repetier_review_rejects_each_independent_preparation_change() {
    let (mut backend, m, task) = mock().await;
    let dir = tempfile::tempdir().unwrap();
    let bytes = b"; nozzle_diameter = 0.4\n";
    let mut p = target();
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, bytes).unwrap();
    p.digest = hash(bytes);
    p.profiles = backend.profiles("test").unwrap();
    let client = backend.repetier.get("test").unwrap().clone();
    p.info = client.review().await.unwrap();
    for change in ["bytes", "info", "profiles"] {
        let mut changed = p.clone();
        match change {
            "bytes" => changed.digest = "different".into(),
            "info" => changed.info = Value::Null,
            _ => backend.configs[0].print_profile = Some("Different".into()),
        }
        backend.jobs.lock().await.insert("one".into(), changed);
        refused(
            backend
                .review_repetier(&client, "start", "test", Some("one"))
                .await,
            "Prepared file or printer changed. Prepare and review again.",
        );
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|a| !matches!(a.as_str(), "startJob" | "stopJob" | "removeJob")));
    task.abort();
}

#[tokio::test]
async fn pending_commands_do_not_mistake_the_unchanged_file_for_a_replacement() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.job.state = JobState::Printing;
    let base = m.model.lock().await.clone();
    for file in [
        crate::duet::staged_path(&p.filename),
        "0:/gcodes/foreign.gcode".into(),
    ] {
        let mut model = base.clone();
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":file}});
        m.snapshots.lock().await.push_back(model);
    }
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.wait_duet(&mut p, "cancel").await,
        "Live job changed while the command was pending. Read fresh status.",
    );
    assert!(m.snapshots.lock().await.is_empty());
    task.abort();

    let (backend, m, task) = mock().await;
    let mut p = target();
    p.job.state = JobState::Printing;
    m.live_sequence
        .lock()
        .await
        .extend([json!(p.filename), json!("foreign")]);
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.wait_repetier(&mut p, "cancel").await,
        "Live job changed while the command was pending. Read fresh status.",
    );
    assert!(m.live_sequence.lock().await.is_empty());
    *m.live.lock().await = json!("foreign");
    refused(
        backend.wait_repetier(&mut p, "start").await,
        "Live job changed while the command was pending. Read fresh status.",
    );
    task.abort();
}

#[tokio::test]
async fn restore_accepts_exactly_five_thousand_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let jobs: BTreeMap<_, _> = (0..5000).map(|i| (i.to_string(), target())).collect();
    std::fs::write(&path, serde_json::to_vec(&jobs).unwrap()).unwrap();
    let backend = empty();
    backend.restore(&path).await.unwrap();
    assert_eq!(backend.jobs.lock().await.len(), 5000);
}

#[tokio::test]
async fn publish_tracks_each_field_and_ignores_identical_observations() {
    for field in 0..9 {
        let backend = empty();
        let mut p = target();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        backend.publish(&mut p).await.unwrap();
        assert_eq!(p.revision, 0, "unchanged field {field}");
        match field {
            0 => p.job.state = JobState::Printing,
            1 => p.job.progress = Some(0.7),
            2 => p.job.seconds_left = Some(10),
            3 => p.staged = Some("owned".into()),
            4 => p.job.detail = Some("Observed".into()),
            5 => p.remote = Some("7".into()),
            6 => p.cancelling = true,
            7 => p.attempted = true,
            _ => p.history = json!({"outcome":"done"}),
        }
        let expected = serde_json::to_value(&p).unwrap();
        backend.publish(&mut p).await.unwrap();
        assert_eq!(p.revision, 1, "changed field {field}");
        assert_eq!(
            serde_json::to_value(backend.tracked("one").await.unwrap()).unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn validate_control_refuses_each_stale_component_and_same_revision_terminal() {
    for field in 0..4 {
        let backend = empty();
        let p = target();
        let mut current = p.clone();
        match field {
            0 => current.job.state = JobState::Done,
            1 => {
                current.revision = 1;
                current.job.state = JobState::Printing;
            }
            2 => {
                current.revision = 1;
                current.remote = Some("replacement".into());
            }
            _ => {
                current.revision = 1;
                current.cancelling = true;
            }
        }
        backend.jobs.lock().await.insert("one".into(), current);
        not_sent(
            backend.validate_control(&p).await,
            "The tracked job changed. Read fresh status before another action.",
        );
    }
}

#[tokio::test]
async fn prusalink_dispatch_preserves_unattempted_terminal_and_replacement_jobs() {
    let (backend, m, task) = prusa_mock().await;
    for (attempted, state, id, detail, expected) in [
        (false, JobState::Ready, 7, "PRINTING", JobState::Ready),
        (true, JobState::Done, 7, "PRINTING", JobState::Done),
        (true, JobState::Printing, 8, "FINISHED", JobState::Ended),
    ] {
        let mut p = target();
        p.attempted = attempted;
        p.job.state = state;
        p.remote = Some("7".into());
        *m.identity.lock().await = Some(id);
        *m.detail.lock().await = detail.into();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        backend.reconcile_job(&mut p).await.unwrap();
        assert_eq!(p.job.state, expected);
        assert_eq!(p.remote.as_deref(), Some("7"));
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    let mut p = target();
    p.filename = "different.gcode".into();
    p.attempted = true;
    p.remote = Some("7".into());
    *m.identity.lock().await = Some(7);
    *m.detail.lock().await = "PRINTING".into();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend.reconcile_job(&mut p).await.unwrap();
    assert_eq!(p.job.state, JobState::Ready);
    task.abort();
}

#[tokio::test]
async fn review_info_checks_nozzle_range_including_upper_boundary() {
    let (backend, m, task) = prusa_mock().await;
    for diameter in [0.0, -0.1, 10.1] {
        *m.nozzle.lock().await = json!(diameter);
        refused(
            backend.review_info(backend.client("test").unwrap()).await,
            "Printer nozzle diameter is unknown or invalid. Set nozzle_diameter to the installed size when the printer does not report it.",
        );
    }
    *m.nozzle.lock().await = json!(10.0);
    assert_eq!(
        backend
            .review_info(backend.client("test").unwrap())
            .await
            .unwrap()["info"]["nozzle_diameter"],
        json!(10.0)
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}

use crate::bambu::tests::fake as dispatch_bambu_fake;

#[tokio::test]
async fn bambu_dispatch_terminal_reports_require_active_execution_and_cancel_intent() {
    let fake = dispatch_bambu_fake::Fake::new().await;
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("bambu".into()),
        host: Some("127.0.0.1".into()),
        port: Some(fake.port),
        serial: Some("TESTSERIAL".into()),
        access_code: Some("test-access".into()),
        cert_sha256: Some(hash(fake.cert.as_ref())),
        lan_control: true,
        ..Default::default()
    };
    let client = Arc::new(crate::bambu::Client::new(config, false).unwrap());
    client.snapshot().await;
    let mut backend = empty();
    backend.bambu.insert("test".into(), client.clone());
    for (wire, state, cancelling, error, expected) in [
        ("FINISH", JobState::Ready, false, 0, JobState::Ready),
        ("FINISH", JobState::Printing, false, 0, JobState::Done),
        ("FINISH", JobState::Printing, false, 1, JobState::Printing),
        ("FAILED", JobState::Ready, false, 0, JobState::Ready),
        ("FAILED", JobState::Printing, false, 0, JobState::Failed),
        ("FAILED", JobState::Printing, true, 0, JobState::Cancelled),
        ("RUNNING", JobState::Ready, false, 1, JobState::Ready),
    ] {
        fake.reports.send(json!({"print":{"gcode_state":wire,"subtask_name":"Test cube","gcode_start_time":123,"print_error":error}})).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let live = client.snapshot().await;
                if live.detail.as_deref().is_some_and(|d| d.starts_with(wire))
                    && (live.state == PrinterState::Error) == (error != 0)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let mut p = target();
        p.filename = "Test cube.gcode.3mf".into();
        p.attempted = true;
        p.job.state = state;
        p.cancelling = cancelling;
        backend.reconcile_bambu(&mut p).await.unwrap();
        assert_eq!(
            p.job.state, expected,
            "{wire} {state:?} cancelling={cancelling} error={error}"
        );
    }
    assert!(fake.commands.lock().await.is_empty());
    fake.reports.send(json!({"print":{"gcode_state":"RUNNING","subtask_name":"Test cube","gcode_start_time":123,"print_error":0}})).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while client.snapshot().await.state != PrinterState::Printing {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for field in 0..5 {
        let mut p = target();
        p.filename = "different.gcode.3mf".into();
        p.attempted = true;
        p.remote = Some("Test cube:123".into());
        p.job.state = JobState::Printing;
        let action = match field {
            0 => {
                p.attempted = false;
                "pause"
            }
            1 => {
                p.remote = None;
                "pause"
            }
            2 => {
                p.remote = Some("other:456".into());
                "pause"
            }
            3 => {
                p.job.state = JobState::Done;
                "pause"
            }
            _ => "resume",
        };
        backend.jobs.lock().await.insert("one".into(), p.clone());
        not_sent(
            backend.bambu_control(&mut p, action, &mut None).await,
            "No matching live job for this command. Read status to reconcile the printer.",
        );
        assert!(fake.commands.lock().await.is_empty(), "field {field}");
    }
    fake.reports
        .send(json!({"print":{"gcode_state":"RUNNING","gcode_start_time":0}}))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while client.snapshot().await.job_id.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut unbound = target();
    unbound.filename = "different.gcode.3mf".into();
    unbound.attempted = true;
    unbound.job.state = JobState::Printing;
    backend
        .jobs
        .lock()
        .await
        .insert("one".into(), unbound.clone());
    not_sent(
        backend
            .bambu_control(&mut unbound, "pause", &mut None)
            .await,
        "No matching live job for this command. Read status to reconcile the printer.",
    );
    assert!(fake.commands.lock().await.is_empty());
    fake.reports
        .send(json!({"print":{"gcode_state":"PREPARE","print_error":0,"gcode_start_time":123}}))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while !client
            .snapshot()
            .await
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("PREPARE"))
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut p = target();
    p.filename = "Test cube.gcode.3mf".into();
    p.attempted = true;
    p.remote = Some("Test cube:123".into());
    p.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    not_sent(
        backend.bambu_control(&mut p, "pause", &mut None).await,
        "No matching live job for this command. Read status to reconcile the printer.",
    );
    assert!(fake.commands.lock().await.is_empty());
    let job = backend
        .bambu_control(&mut p, "cancel", &mut None)
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert!(backend.tracked("one").await.unwrap().cancelling);
    let commands = fake.commands.lock().await;
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["print"]["command"], "stop");
    drop(commands);
    client.shutdown().await;
}

#[tokio::test]
async fn terminal_without_staging_reconciles_without_a_machine() {
    let backend = empty();
    let mut p = target();
    p.job.state = JobState::Done;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend.reconcile_job(&mut p).await.unwrap();
    assert_eq!(p.job.state, JobState::Done);
    assert!(p.staged.is_none());
}

#[tokio::test]
async fn ready_refuses_busy_detail_without_a_job() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "BUSY".into();
    let snapshot = backend.client("test").unwrap().snapshot().await.unwrap();
    refused(
        ready(&snapshot),
        "Printer is not idle and ready. Read status and resolve active work or attention before starting.",
    );
    task.abort();
}

#[tokio::test]
async fn control_selection_requires_every_tracked_component() {
    for defect in ["printer", "attempt", "state", "remote"] {
        let (mut backend, m, task) = prusa_mock().await;
        backend.transitions.insert("test".into(), Mutex::new(()));
        *m.identity.lock().await = Some(7);
        *m.detail.lock().await = "PRINTING".into();
        let mut p = target();
        p.attempted = defect != "attempt";
        p.job.state = if defect == "state" {
            JobState::Paused
        } else {
            JobState::Printing
        };
        p.remote = if defect == "remote" {
            None
        } else {
            Some("7".into())
        };
        if defect == "printer" {
            p.job.printer = "other".into();
        }
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend.control("test", "pause", JobState::Printing).await,
            "No matching tracked job. Read status to reconcile the printer.",
        );
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|(method, _)| *method == Method::GET));
        task.abort();
    }
}

#[tokio::test]
async fn prusalink_resume_requires_paused_and_filename_must_match() {
    let (backend, m, task) = prusa_mock().await;
    *m.identity.lock().await = Some(7);
    *m.detail.lock().await = "PRINTING".into();
    let mut p = target();
    p.attempted = true;
    p.remote = Some("7".into());
    p.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), p.clone());
    not_sent(
        backend.dispatch_control(&mut p, "resume", &mut None).await,
        "Printer readiness is unknown or this transition is unavailable. Read fresh status.",
    );
    p.filename = "different.gcode".into();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    not_sent(
        backend.dispatch_control(&mut p, "pause", &mut None).await,
        "The live job differs from the reviewed job. Read fresh status and confirm again.",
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
async fn octoprint_unbound_idle_does_not_read_terminal_history() {
    let (backend, m, task) = octo_mock().await;
    let mut p = target();
    p.attempted = true;
    backend.reconcile_octoprint(&mut p).await.unwrap();
    assert_eq!(p.job.state, JobState::Ready);
    assert_eq!(p.remote, None);
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn octoprint_control_refuses_unattempted_and_wrong_transition() {
    for defect in ["attempt", "transition"] {
        let (backend, m, task) = octo_mock().await;
        *m.state.lock().await = "Printing".into();
        let mut p = target();
        p.attempted = defect != "attempt";
        p.remote = Some(format!("local/{}", p.filename));
        p.job.state = JobState::Printing;
        backend.jobs.lock().await.insert("one".into(), p.clone());
        let action = if defect == "transition" {
            "resume"
        } else {
            "pause"
        };
        not_sent(
            backend.dispatch_control(&mut p, action, &mut None).await,
            "No matching live job for this command or readiness is unknown. Read fresh status to reconcile the printer.",
        );
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|method| *method == Method::GET));
        task.abort();
    }
}

#[tokio::test]
async fn printer_kind_selects_requested_configuration_and_defaults() {
    let (mut backend, _, task) = octo_mock().await;
    let mut other = backend.configs[0].clone();
    other.id = "other".into();
    other.kind = Some("moonraker".into());
    backend.configs.push(other);
    assert_eq!(backend.printer_kind("test"), "octoprint");
    assert_eq!(backend.printer_kind("other"), "moonraker");
    assert_eq!(backend.printer_kind("absent"), "prusalink");
    backend.configs[0].kind = None;
    assert_eq!(backend.printer_kind("test"), "prusalink");
    task.abort();
}

#[tokio::test]
async fn unsupported_actions_keep_backend_specific_messages() {
    let (mut backend, _, task) = mock().await;
    not_sent(
        backend.check_action("test", "resume"),
        crate::repetier::RESUME,
    );
    not_sent(
        backend.check_action("test", "unknown"),
        "This printer does not support this action. Choose a supported control.",
    );
    let mut p = backend.configs[0].clone();
    p.kind = Some("moonraker".into());
    p.slug = None;
    backend.repetier.clear();
    backend.moonraker.insert(
        "test".into(),
        Arc::new(crate::moonraker::Client::new(p.clone()).unwrap()),
    );
    backend.configs[0] = p;
    not_sent(
        backend.check_action("test", "resume"),
        crate::moonraker::RESUME,
    );
    not_sent(
        backend.check_action("test", "unknown"),
        "This printer does not support this action. Choose a supported control.",
    );
    task.abort();
}

#[tokio::test]
async fn octoprint_terminal_identity_requires_both_name_and_origin() {
    for defect in ["name", "origin"] {
        let (backend, m, task) = octo_mock().await;
        let mut p = target();
        p.attempted = true;
        p.remote = Some(format!("local/{}", p.filename));
        p.job.state = JobState::Printing;
        *m.stored.lock().await = Some(json!({
            "name":if defect == "name" {"other.gcode"} else {p.filename.as_str()},
            "origin":if defect == "origin" {"sdcard"} else {"local"},
            "prints":{"last":{"date":2,"success":true}}
        }));
        refused(
            backend.reconcile_octoprint(&mut p).await,
            "Stored file identity differs from the tracked job. Read fresh status.",
        );
        assert_eq!(p.job.state, JobState::Printing);
        task.abort();
    }
}

#[tokio::test]
async fn octoprint_wait_requires_matching_path_and_live_paused_state() {
    // Each case owns its printer and server, so the real reconciliation windows overlap.
    let case = |defect: &'static str| async move {
        let (backend, m, task) = octo_mock().await;
        let mut p = target();
        p.job.state = JobState::Paused;
        p.remote = Some(format!("local/{}", p.filename));
        *m.state.lock().await = if defect == "path" {
            "Paused"
        } else {
            "Printing"
        }
        .into();
        if defect == "path" {
            *m.file.lock().await =
                Some(json!({"name":p.filename,"path":"other.gcode","origin":"local"}));
        }
        backend.jobs.lock().await.insert("one".into(), p.clone());
        refused(
            backend.wait_octoprint(&mut p, "pause").await,
            "OctoPrint command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command.",
        );
        assert!(m
            .requests
            .lock()
            .await
            .iter()
            .all(|method| *method == Method::GET));
        task.abort();
    };
    tokio::join!(case("path"), case("state"));
}

#[tokio::test]
async fn octoprint_start_validates_each_uploaded_and_selected_component() {
    for defect in [
        "origin",
        "type",
        "size",
        "selected_identity",
        "selected_path",
        "selected_size",
    ] {
        let (backend, m, task) = octo_mock().await;
        *m.upload_defect.lock().await = Some(defect.into());
        let dir = tempfile::tempdir().unwrap();
        let mut p = target();
        let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
        assert_eq!(bytes.len(), 30);
        p.path = dir.path().join("job.gcode");
        std::fs::write(&p.path, bytes).unwrap();
        p.digest = hash(bytes);
        p.profiles = backend.profiles("test").unwrap();
        let client = backend.octoprint.get("test").unwrap();
        p.info = client
            .review(&client.snapshot().await.unwrap())
            .await
            .unwrap();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        refused(
            backend.start_job(&mut p, &mut None).await,
            if defect.starts_with("selected") {
                "Selected file differs from the reviewed upload. Read status and review selection before starting."
            } else {
                "The uploaded file differs from the reviewed file. Check its stored name, location, type, and size."
            },
        );
        assert!(!p.attempted);
        assert_eq!(p.job.state, JobState::Ready);
        assert_eq!(
            m.requests
                .lock()
                .await
                .iter()
                .filter(|method| **method == Method::POST)
                .count(),
            if defect.starts_with("selected") { 2 } else { 1 }
        );
        task.abort();
    }
}

struct ControlMoon {
    defect: &'static str,
    commands: Mutex<usize>,
}
async fn control_moon_reply(
    State(m): State<Arc<ControlMoon>>,
    request: axum::extract::Request,
) -> Json<Value> {
    let path = request.uri().path().to_owned();
    let command = request.method() == Method::POST;
    let _ = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    if command {
        *m.commands.lock().await += 1;
    }
    let cancelled = m.defect == "none" && *m.commands.lock().await > 0;
    let name = if matches!(m.defect, "name" | "wait_name") {
        "other.gcode".to_owned()
    } else {
        target().filename
    };
    let result = match path.as_str() {
        "/printer/print/cancel" => json!("ok"),
        "/server/info" => json!({"klippy_connected":true,"klippy_state":"ready"}),
        "/printer/objects/list" => {
            json!({"objects":["webhooks","print_stats","virtual_sdcard","pause_resume"]})
        }
        "/printer/objects/query" => json!({"eventtime":1,"status":{
            "webhooks":{"state":"ready"},
            "print_stats":{"state":if cancelled {"cancelled"} else {"printing"},"filename":name},
            "virtual_sdcard":{"is_active":!cancelled},"pause_resume":{"is_paused":false}}}),
        "/server/history/list" => json!({"jobs":[]}),
        "/server/files/metadata" => json!({"filename":name,"job_id":"A"}),
        "/server/history/job" => json!({"job":{"filename":name,"job_id":"A",
            "exists":m.defect != "exists","metadata":{"size":if m.defect == "size" {999} else {30}},
            "status":if cancelled {"cancelled"} else if m.defect == "status" {"completed"} else {"in_progress"}}}),
        _ => json!({}),
    };
    Json(json!({"result":result}))
}

/// Until a Cancel is confirmed, no other command may use the printer.
#[tokio::test]
async fn moonraker_cancel_keeps_the_printer_until_it_is_confirmed() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m = Arc::new(ControlMoon {
        defect: "none",
        commands: Mutex::new(0),
    });
    let mut backend = empty();
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("moonraker".into()),
        url: Some(format!("http://{}", listener.local_addr().unwrap())),
        ..Default::default()
    };
    backend.moonraker.insert(
        "test".into(),
        Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()),
    );
    backend.configs.push(config);
    let app = Router::new()
        .fallback(any(control_moon_reply))
        .with_state(m.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut p = target();
    p.attempted = true;
    p.job.state = JobState::Printing;
    p.remote = Some("A".into());
    p.history = json!({"size":30});
    backend.jobs.lock().await.insert("one".into(), p.clone());
    let mut guard = Some(Arc::new(Mutex::new(())).lock_owned().await);
    let job = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        backend.moonraker_control(&mut p, "cancel", &mut guard),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert!(guard.is_some());
    assert_eq!(*m.commands.lock().await, 1);
    task.abort();
}
#[tokio::test]
async fn moonraker_control_requires_each_execution_and_readiness_component() {
    for defect in [
        "attempt",
        "state",
        "name",
        "exists",
        "size",
        "status",
        "wait_name",
        "wait_identity",
        "wait_pending",
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = Arc::new(ControlMoon {
            defect,
            commands: Mutex::new(0),
        });
        let mut backend = empty();
        let p = crate::config::Printer {
            id: "test".into(),
            name: "Test".into(),
            model: "Test".into(),
            kind: Some("moonraker".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            ..Default::default()
        };
        backend.moonraker.insert(
            "test".into(),
            Arc::new(crate::moonraker::Client::new(p.clone()).unwrap()),
        );
        backend.configs.push(p);
        let server_state = m.clone();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .fallback(any(control_moon_reply))
                    .with_state(server_state),
            )
            .await
            .unwrap();
        });
        // A refusal must exercise the selected execution defect, not an
        // unavailable printer caused by an incomplete synthetic reply.
        let live = backend.moonraker["test"].snapshot().await.unwrap();
        assert_eq!(live.printer.state, PrinterState::Printing, "{defect}");
        assert_eq!(live.printer.job_id.as_deref(), Some("A"), "{defect}");
        assert_eq!(live.history["exists"], json!(defect != "exists"));
        assert_eq!(
            live.history["metadata"]["size"],
            json!(if defect == "size" { 999 } else { 30 })
        );
        let mut p = target();
        p.attempted = defect != "attempt";
        p.job.state = if defect == "state" {
            JobState::Done
        } else {
            JobState::Printing
        };
        p.remote = Some("A".into());
        p.history = json!({"size":30});
        backend.jobs.lock().await.insert("one".into(), p.clone());
        if defect.starts_with("wait_") {
            p.job.state = JobState::Paused;
            p.remote = if defect == "wait_name" {
                None
            } else if defect == "wait_pending" {
                Some("A".into())
            } else {
                Some("B".into())
            };
            backend.jobs.lock().await.insert("one".into(), p.clone());
            refused(
                backend.wait_moonraker(&mut p, "pause").await,
                if defect == "wait_pending" {
                    "Moonraker command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command."
                } else {
                    "Live job changed while the command was pending. Read fresh status."
                },
            );
        } else {
            not_sent(
                backend.dispatch_control(&mut p, "pause", &mut None).await,
                "No matching live job or readiness is unknown. Read fresh status to reconcile the printer.",
            );
        }
        assert_eq!(*m.commands.lock().await, 0);
        task.abort();
    }
}

#[tokio::test]
async fn prusalink_successful_cleanup_preserves_upload_validation_refusal() {
    let (backend, m, task) = prusa_mock().await;
    *m.stage_upload.lock().await = true;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
    p.path = dir.path().join("job.gcode");
    std::fs::write(&p.path, bytes).unwrap();
    p.digest = hash(bytes);
    p.profiles = backend.profiles("test").unwrap();
    p.info = backend
        .review_info(backend.client("test").unwrap())
        .await
        .unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    refused(
        backend.start_job(&mut p, &mut None).await,
        "The uploaded file differs from the reviewed file. Prepare and review the job again.",
    );
    assert!(!p.attempted);
    let requests = m.requests.lock().await;
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| *method == Method::PUT)
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(method, _)| *method == Method::DELETE)
            .count(),
        1
    );
    assert!(requests.iter().all(|(method, _)| *method != Method::POST));
    task.abort();
}

#[tokio::test]
async fn bambu_closed_backend_refuses_consumed_start_and_unbound_review() {
    let mut backend = empty();
    let p = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Test".into(),
        kind: Some("bambu".into()),
        host: Some("127.0.0.1".into()),
        serial: Some("SYNTHETIC".into()),
        access_code: Some("synthetic".into()),
        cert_sha256: Some("0".repeat(64)),
        lan_control: true,
        ..Default::default()
    };
    let client = Arc::new(crate::bambu::Client::new(p.clone(), true).unwrap());
    // Close before the first snapshot: no MQTT worker or connection can be started.
    client.shutdown().await;
    backend.bambu.insert("test".into(), client);
    backend.configs.push(p);
    for attempted in [true, false] {
        let mut p = target();
        p.attempted = attempted;
        if !attempted {
            p.job.state = JobState::Printing;
        }
        refused(
            backend.start_job(&mut p, &mut None).await,
            "Start was already attempted. Read status to reconcile it; Start will not be repeated.",
        );
    }
    for defect in ["printer", "remote"] {
        let mut p = target();
        if defect == "printer" {
            p.job.printer = "other".into();
        }
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend.review_action("pause", "test", None).await,
            "No matching tracked job. Read status to reconcile the printer.",
        );
    }
}

#[test]
fn pending_commands_emit_the_specific_do_not_repeat_notice() {
    // Each child process waits ten real seconds; start all of them before collecting any.
    let children = [
        (
            "prusalink_control_requires_live_job_transition_and_acceptance",
            "PrusaLink",
            "pause",
        ),
        (
            "octoprint_review_and_start_validate_saved_identity_before_any_mutation",
            "OctoPrint",
            "pause",
        ),
        (
            "moonraker_control_requires_each_execution_and_readiness_component",
            "Moonraker",
            "pause",
        ),
    ]
    .map(|(test, backend, action)| {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("printers::branch_tests::{test}"),
                "--nocapture",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        (child, backend, action)
    });
    for (child, backend, action) in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        let notice = format!(
            "{backend} {action} is pending. Waiting for fresh status; do not repeat the command."
        );
        assert_eq!(stderr.matches(&notice).count(), 1, "{stderr}");
    }
}

#[tokio::test]
async fn octoprint_review_identity_matrix_never_sends_commands() {
    let (backend, m, task) = octo_mock().await;
    *m.state.lock().await = "Printing".into();
    let live = backend.octoprint["test"].snapshot().await.unwrap();
    let mut base = target();
    base.remote = live.printer.job_id;
    for variant in 0..6 {
        let mut p = base.clone();
        p.attempted = variant != 0;
        match variant {
            2 => p.remote = None,
            3 => p.remote = Some("replacement".into()),
            4 => *m.state.lock().await = "Inconsistent".into(),
            5 => {
                *m.file.lock().await =
                    Some(json!({"name":p.filename,"path":"other.gcode","origin":"local"}))
            }
            _ => {}
        }
        if variant == 5 {
            p.remote = backend.octoprint["test"]
                .snapshot()
                .await
                .unwrap()
                .printer
                .job_id;
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("cancel", "test", Some("one")).await;
        if variant < 2 {
            result.unwrap();
        } else {
            not_sent(
                result,
                "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
            );
        }
        *m.state.lock().await = "Printing".into();
        *m.file.lock().await = None;
    }
    for variant in 0..3 {
        let mut p = base.clone();
        match variant {
            0 => p.job.printer = "another".into(),
            1 => p.remote = None,
            _ => p.remote = Some("replacement".into()),
        }
        backend.jobs.lock().await.insert("one".into(), p);
        not_sent(
            backend.review_action("cancel", "test", None).await,
            "No matching tracked job. Read status to reconcile the printer.",
        );
    }
    backend.jobs.lock().await.insert("one".into(), base);
    backend.review_action("cancel", "test", None).await.unwrap();
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn duet_review_identity_and_prepared_content_matrix() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let dir = dispatch_scratch();
    let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
    let mut base = target();
    base.path = dir.path().join("job.gcode");
    std::fs::write(&base.path, bytes).unwrap();
    base.digest = hash(bytes);
    base.info = backend.duet["test"].review().await.unwrap();
    base.profiles = backend.profiles("test").unwrap();
    for variant in 0..6 {
        let mut p = base.clone();
        match variant {
            1 => p.attempted = true,
            2 => p.job.state = JobState::Cancelled,
            3 => p.digest = "changed".into(),
            4 => p.info = Value::Null,
            5 => p.profiles = Value::Null,
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("start", "test", Some("one")).await;
        match variant {
            0 => result.unwrap(),
            1 | 2 => refused(
                result,
                "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
            ),
            _ => refused(
                result,
                "Prepared file or printer changed. Prepare and review again.",
            ),
        }
    }
    let identity = crate::duet::staged_path(&base.filename);
    {
        let mut model = m.model.lock().await;
        model["state"]["status"] = json!("processing");
        model["job"] = json!({"file":{"fileName":identity}});
    }
    base.remote = Some(identity);
    for variant in 0..5 {
        let mut p = base.clone();
        p.attempted = variant != 0;
        match variant {
            2 => p.remote = None,
            3 => p.remote = Some("replacement".into()),
            4 => m.model.lock().await["state"]["status"] = json!("idle"),
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("cancel", "test", Some("one")).await;
        if variant < 2 {
            result.unwrap();
        } else {
            not_sent(
                result,
                "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
            );
        }
    }
    m.model.lock().await["state"]["status"] = json!("processing");
    for variant in 0..4 {
        let mut p = base.clone();
        match variant {
            1 => p.job.printer = "other".into(),
            2 => p.remote = None,
            3 => p.remote = Some("replacement".into()),
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("cancel", "test", None).await;
        if variant == 0 {
            result.unwrap();
        } else {
            not_sent(
                result,
                "No matching tracked job. Read status to reconcile the printer.",
            );
        }
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}

#[test]
fn nozzle_scan_includes_both_regions_and_accepts_exact_tolerance() {
    let info = json!({"info":{"nozzle_diameter":0.4}});
    for tail in [false, true] {
        let mut bytes = vec![b'\n'; 600_000];
        let comment = b"; nozzle_diameter = 0.4\n";
        let offset = if tail { bytes.len() - comment.len() } else { 0 };
        bytes[offset..offset + comment.len()].copy_from_slice(comment);
        check_nozzle(&bytes, &info).unwrap();
    }
    check_nozzle(
        b"; nozzle_diameter = 0.0001\n",
        &json!({"info":{"nozzle_diameter":0.0002}}),
    )
    .unwrap();
    check_nozzle(
        b"; nozzle_diameter = 0.0001\n; nozzle_diameter = 0.0002\n",
        &json!({"info":{"nozzle_diameter":0.0001}}),
    )
    .unwrap();
}

#[tokio::test]
async fn terminal_report_latching_is_backend_specific() {
    let (octo, _, ot) = octo_mock().await;
    let (duet, _, dt) = duet_dispatch_mock().await;
    let (repetier, _, rt) = mock().await;
    let (prusa, _, pt) = prusa_mock().await;
    assert!(octo.latches_terminal_reports("test"));
    assert!(duet.latches_terminal_reports("test"));
    assert!(repetier.latches_terminal_reports("test"));
    assert!(!prusa.latches_terminal_reports("test"));
    assert!(!octo.latches_terminal_reports("absent"));
    for task in [ot, dt, rt, pt] {
        task.abort();
    }
}

#[tokio::test]
async fn prepared_status_and_forget_do_not_reconcile_or_delete_ready_staging() {
    for attempted in [false, true] {
        let (backend, m, task) = prusa_mock().await;
        let mut p = target();
        p.attempted = attempted;
        p.staged = Some(format!("/usb/{}", p.filename));
        backend.jobs.lock().await.insert("one".into(), p);
        if !attempted {
            assert_eq!(backend.job("one").await.unwrap().state, JobState::Ready);
            assert!(m.requests.lock().await.is_empty());
        }
        if attempted {
            backend.forget("one").await.unwrap();
            assert!(m.requests.lock().await.is_empty());
            assert!(matches!(backend.job("one").await, Err(Error::NotFound)));
        }
        task.abort();
    }
}

#[tokio::test]
async fn prusalink_list_reconciles_only_the_matching_printer() {
    let (mut backend, m, task) = prusa_mock().await;
    let mut other = backend.configs[0].clone();
    other.id = "other".into();
    // A second printer that is switched off.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    other.url = Some(format!("http://{}", closed.local_addr().unwrap()));
    drop(closed);
    backend
        .clients
        .push(Some(Arc::new(Client::new(other.clone()).unwrap())));
    backend.configs.push(other);
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    let mut p = target();
    p.attempted = true;
    p.remote = Some("7".into());
    p.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), p);
    assert_eq!(backend.printers().await.unwrap().len(), 2);
    let saved = backend.tracked("one").await.unwrap();
    assert_eq!(saved.job.state, JobState::Printing);
    assert_eq!(saved.remote.as_deref(), Some("7"));
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}

async fn review_moon_reply(
    State(m): State<Arc<OctoMock>>,
    request: axum::extract::Request,
) -> Json<Value> {
    let path = request.uri().path().to_owned();
    m.requests.lock().await.push(request.method().clone());
    let _ = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    let state = m.state.lock().await.clone();
    let name = target().filename;
    let result = match path.as_str() {
        "/server/info" => {
            json!({"klippy_connected":true,"klippy_state":"ready","moonraker_version":"synthetic"})
        }
        "/printer/info" => json!({"state":"ready","hostname":"synthetic","software_version":"1"}),
        "/printer/objects/list" => {
            json!({"objects":["webhooks","print_stats","virtual_sdcard","toolhead","configfile","mcu"]})
        }
        "/printer/objects/query" => json!({"eventtime":1.0,"status":{
            "webhooks":{"state":"ready"},"print_stats":{"state":state,"filename":name},
            "virtual_sdcard":{"is_active":state=="printing"},
            "toolhead":{"extruder":"extruder","axis_minimum":[0,0,0],"axis_maximum":[200,200,200]},
            "configfile":{"settings":{"extruder":{"nozzle_diameter":0.4},"mcu":{}},"config":{}},
            "mcu":{"mcu_version":"1"}
        }}),
        "/server/history/list" => json!({"jobs":[]}),
        "/server/files/metadata" => json!({"filename":name,"job_id":"A"}),
        "/server/history/job" => {
            json!({"job":{"filename":name,"job_id":"A","status":"in_progress"}})
        }
        _ => json!({}),
    };
    Json(json!({"result":result}))
}

#[tokio::test]
async fn moonraker_review_checks_each_identity_and_content_component() {
    let (mut backend, m, old_task) = octo_mock().await;
    old_task.abort();
    backend.octoprint.clear();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = &mut backend.configs[0];
    config.kind = Some("moonraker".into());
    config.url = Some(format!("http://{}", listener.local_addr().unwrap()));
    config.resume_commissioned = true;
    backend.moonraker.insert(
        "test".into(),
        Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()),
    );
    let app = Router::new()
        .fallback(any(review_moon_reply))
        .with_state(m.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    *m.state.lock().await = "standby".into();
    assert!(backend.latches_terminal_reports("test"));
    let client = &backend.moonraker["test"];
    let live = client.snapshot().await.unwrap();
    assert_eq!(live.printer.state, PrinterState::Idle);
    let mut base = target();
    let dir = dispatch_scratch();
    base.path = dir.path().join("job.gcode");
    let bytes = b"; nozzle_diameter = 0.4\n";
    std::fs::write(&base.path, bytes).unwrap();
    base.digest = hash(bytes);
    base.info = client.review(&live).await.unwrap();
    base.profiles = backend.profiles("test").unwrap();
    for variant in 0..6 {
        let mut p = base.clone();
        match variant {
            1 => p.attempted = true,
            2 => p.job.state = JobState::Cancelled,
            3 => p.digest = "changed".into(),
            4 => p.info = Value::Null,
            5 => p.profiles = Value::Null,
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("start", "test", Some("one")).await;
        match variant {
            0 => result.unwrap(),
            1 | 2 => refused(
                result,
                "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
            ),
            _ => refused(
                result,
                "Prepared file or printer changed. Prepare and review again.",
            ),
        }
    }
    *m.state.lock().await = "printing".into();
    base.remote = Some("A".into());
    base.attempted = true;
    for variant in 0..5 {
        let mut p = base.clone();
        match variant {
            1 => p.job.printer = "other".into(),
            2 => p.remote = None,
            3 => p.remote = Some("B".into()),
            4 => *m.state.lock().await = "standby".into(),
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("cancel", "test", None).await;
        match variant {
            0 => result.unwrap(),
            4 => not_sent(
                result,
                "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
            ),
            _ => not_sent(
                result,
                "No matching tracked job. Read status to reconcile the printer.",
            ),
        }
    }
    *m.state.lock().await = "printing".into();
    for variant in 0..4 {
        let mut p = base.clone();
        match variant {
            0 => p.remote = Some("B".into()),
            1 => p.filename = "other.gcode".into(),
            2 => p.info = Value::Null,
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let action = if variant >= 2 { "resume" } else { "cancel" };
        let result = backend.review_action(action, "test", Some("one")).await;
        match variant {
            0 | 1 => not_sent(
                result,
                "The live job differs from the reviewed job or readiness is unknown. Read fresh status.",
            ),
            2 => not_sent(
                result,
                "Review the printer configuration and commission resume before resuming.",
            ),
            _ => result.unwrap(),
        }
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn preparation_refuses_each_binary_format_and_duplicate_id() {
    use std::os::unix::fs::PermissionsExt;
    let (mut backend, m, task) = octo_mock().await;
    let dir = dispatch_scratch();
    let input = dir.path().join("input.3mf");
    std::fs::write(&input, b"synthetic").unwrap();
    let script = dir.path().join("slicer");
    std::fs::write(&script, "#!/bin/sh\ncp payload sliced.gcode\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    backend.slicers.insert(
        "test".into(),
        crate::slicer::Config {
            kind: "prusaslicer".into(),
            path: Some(std::fs::canonicalize(script).unwrap()),
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 30,
        },
    );
    let comment = b"\n; nozzle_diameter = 0.4\nG1 X0\n";
    for prefix in [b"\0".as_slice(), b"\xff"] {
        let bytes = [prefix, comment].concat();
        std::fs::write(dir.path().join("payload"), bytes).unwrap();
        refused(
            backend
                .prepare("one", &input, "test", Options::default())
                .await,
            "Use text G-code. Binary G-code support is not established for this printer.",
        );
        assert!(backend.jobs.lock().await.is_empty());
    }
    std::fs::write(dir.path().join("payload"), comment).unwrap();
    backend
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    refused(
        backend
            .prepare("one", &input, "test", Options::default())
            .await,
        "Job storage is full or this id is already in use.",
    );
    assert_eq!(backend.jobs.lock().await.len(), 1);
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn freshly_sliced_text_outside_ascii_is_kept_in_comments_only() {
    use std::os::unix::fs::PermissionsExt;
    let (mut backend, m, task) = octo_mock().await;
    let dir = dispatch_scratch();
    let input = dir.path().join("input.3mf");
    std::fs::write(&input, b"synthetic").unwrap();
    let script = dir.path().join("slicer");
    std::fs::write(&script, "#!/bin/sh\ncp payload sliced.gcode\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    backend.slicers.insert(
        "test".into(),
        crate::slicer::Config {
            kind: "prusaslicer".into(),
            path: Some(std::fs::canonicalize(script).unwrap()),
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 30,
        },
    );
    let comments =
        "; nozzle_diameter = 0.4\n; filament = PLA Wei\u{df} \u{1f525} 210 \u{b0}C\nG1 X0\n";
    std::fs::write(
        dir.path().join("payload"),
        format!("{comments}M117 Wei\u{df}\n"),
    )
    .unwrap();
    let error = backend
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("on line 4, outside a comment"), "{error}");
    assert!(backend.jobs.lock().await.is_empty());
    std::fs::write(dir.path().join("payload"), comments).unwrap();
    backend
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    {
        let jobs = backend.jobs.lock().await;
        let job = jobs.get("one").unwrap();
        assert_eq!(job.digest, hash(comments.as_bytes()));
        assert_eq!(std::fs::read(&job.path).unwrap(), comments.as_bytes());
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn prusalink_status_propagates_persistence_errors() {
    for list in [false, true] {
        let (backend, m, task) = prusa_mock().await;
        let dir = dispatch_scratch();
        let backend = backend.with_store(dir.path().join("missing/state"));
        let mut p = target();
        p.attempted = true;
        *m.detail.lock().await = "PRINTING".into();
        *m.identity.lock().await = Some(7);
        backend.jobs.lock().await.insert("one".into(), p);
        let error = if list {
            backend.printers().await.unwrap_err()
        } else {
            backend.printer("test").await.unwrap_err()
        };
        assert_eq!(error.to_string(), Error::Unavailable.to_string());
        task.abort();
    }
}

#[tokio::test]
async fn bambu_review_refuses_each_consumed_or_changed_preparation() {
    use std::sync::atomic::Ordering;
    let fake = dispatch_bambu_fake::Fake::new().await;
    fake.ready.store(true, Ordering::SeqCst);
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Synthetic".into(),
        kind: Some("bambu".into()),
        host: Some("127.0.0.1".into()),
        port: Some(fake.port),
        serial: Some("TESTSERIAL".into()),
        access_code: Some("test-access".into()),
        cert_sha256: Some(hash(fake.cert.as_ref())),
        lan_control: true,
        ..Default::default()
    };
    let client = Arc::new(crate::bambu::Client::new(config.clone(), false).unwrap());
    let mut backend = empty();
    backend.bambu.insert("test".into(), client.clone());
    backend.configs.push(config);
    assert!(backend.latches_terminal_reports("test"));
    assert_eq!(client.snapshot().await.state, PrinterState::Idle);
    let dir = dispatch_scratch();
    let mut base = target();
    base.path = dir.path().join("job.3mf");
    let bytes = b"synthetic archive";
    std::fs::write(&base.path, bytes).unwrap();
    base.digest = hash(bytes);
    base.profiles = backend.profiles("test").unwrap();
    for variant in 0..4 {
        let mut p = base.clone();
        match variant {
            0 => p.attempted = true,
            1 => p.job.state = JobState::Cancelled,
            2 => p.digest = "changed".into(),
            _ => p.profiles = Value::Null,
        }
        backend.jobs.lock().await.insert("one".into(), p);
        refused(
            backend.review_action("start", "test", Some("one")).await,
            if variant < 2 {
                "Start was already attempted. Check printer status to see whether the job started; do not repeat Start."
            } else {
                "Prepared file or printer changed. Prepare and review again."
            },
        );
    }
    assert!(fake.commands.lock().await.is_empty());
    client.shutdown().await;
}

#[test]
fn sdcp_terminal_reports_are_latched_without_connecting() {
    let mut backend = empty();
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Synthetic".into(),
        kind: Some("elegoo-sdcp".into()),
        host: Some("127.0.0.1".into()),
        profile: Some("centauri".into()),
        ..Default::default()
    };
    backend.sdcp.insert(
        "test".into(),
        Arc::new(crate::elegoo_sdcp::Client::new(config).unwrap()),
    );
    assert!(backend.latches_terminal_reports("test"));
}

#[cfg(unix)]
#[tokio::test]
async fn bambu_prepare_refuses_duplicate_id_even_with_free_capacity() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let fake = dispatch_bambu_fake::Fake::new().await;
    let config = crate::config::Printer {
        id: "test".into(),
        name: "Test".into(),
        model: "Synthetic".into(),
        kind: Some("bambu".into()),
        host: Some("127.0.0.1".into()),
        port: Some(fake.port),
        serial: Some("TESTSERIAL".into()),
        access_code: Some("test-access".into()),
        cert_sha256: Some(hash(fake.cert.as_ref())),
        ..Default::default()
    };
    let client = Arc::new(crate::bambu::Client::new(config.clone(), false).unwrap());
    let mut backend = empty();
    backend.bambu.insert("test".into(), client.clone());
    backend.configs.push(config);
    let dir = dispatch_scratch();
    let input = dir.path().join("input.3mf");
    std::fs::write(&input, b"synthetic").unwrap();
    let payload = std::fs::File::create(dir.path().join("payload")).unwrap();
    let mut zip = zip::ZipWriter::new(payload);
    zip.start_file(
        "Metadata/plate_1.gcode",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"; nozzle_diameter = 0.4\nG1 X0\n").unwrap();
    zip.finish().unwrap();
    let script = dir.path().join("slicer");
    std::fs::write(&script, "#!/bin/sh\ncp payload sliced.3mf\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    backend.slicers.insert(
        "test".into(),
        crate::slicer::Config {
            kind: "orcaslicer".into(),
            path: Some(std::fs::canonicalize(script).unwrap()),
            datadir: Some(std::fs::canonicalize(dir.path()).unwrap()),
            definition: None,
            settings: vec![],
            timeout_seconds: 30,
        },
    );
    backend
        .prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    refused(
        backend
            .prepare("one", &input, "test", Options::default())
            .await,
        "Job storage is full or this id is already in use.",
    );
    assert_eq!(backend.jobs.lock().await.len(), 1);
    assert!(fake.commands.lock().await.is_empty());
    client.shutdown().await;
}

#[tokio::test]
async fn prusalink_review_fallback_requires_printer_and_remote_identity() {
    let (backend, m, task) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    for variant in 0..4 {
        let mut p = target();
        p.remote = Some("7".into());
        match variant {
            1 => p.job.printer = "other".into(),
            2 => p.remote = None,
            3 => p.remote = Some("8".into()),
            _ => {}
        }
        backend.jobs.lock().await.insert("one".into(), p);
        let result = backend.review_action("cancel", "test", None).await;
        if variant == 0 {
            result.unwrap();
        } else {
            not_sent(
                result,
                "No matching tracked job. Read status to reconcile the printer.",
            );
        }
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    task.abort();
}

fn dispatch_scratch() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.lane");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

#[tokio::test]
async fn dispatch_starts_reviewed_octoprint_and_prusalink_uploads() {
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        dispatch_starts_reviewed_octoprint_and_prusalink_uploads_bounded(),
    )
    .await
    .unwrap();
}
async fn dispatch_starts_reviewed_octoprint_and_prusalink_uploads_bounded() {
    for octo in [true, false] {
        let (backend, task) = if octo {
            let (backend, m, task) = octo_mock().await;
            *m.dispatch.lock().await = true;
            *m.file.lock().await = Some(json!({"name":target().filename,"path":target().filename,
                "origin":"local","size":30}));
            (backend, task)
        } else {
            let (backend, m, task) = prusa_mock().await;
            *m.dispatch.lock().await = true;
            (backend, task)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut p = target();
        let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
        assert_eq!(bytes.len(), 30);
        p.path = dir.path().join("job.gcode");
        std::fs::write(&p.path, bytes).unwrap();
        p.digest = hash(bytes);
        p.profiles = backend.profiles("test").unwrap();
        p.info = if octo {
            let client = backend.octoprint.get("test").unwrap();
            client
                .review(&client.snapshot().await.unwrap())
                .await
                .unwrap()
        } else {
            backend
                .review_info(backend.client("test").unwrap())
                .await
                .unwrap()
        };
        backend.jobs.lock().await.insert("one".into(), p.clone());
        let result = backend.start_job(&mut p, &mut None).await.unwrap();
        assert_eq!(result.state, JobState::Printing);
        assert!(p.attempted);
        assert!(p.staged.is_some());
        task.abort();
    }
}

#[tokio::test]
async fn duet_halt_without_owned_execution_keeps_preparation_ready() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (backend, m, task) = duet_dispatch_mock().await;
        m.model.lock().await["state"]["status"] = json!("halted");
        let mut p = target();
        p.attempted = true;
        backend.jobs.lock().await.insert("one".into(), p);
        backend.reconcile_all().await.unwrap();
        assert_eq!(
            backend.jobs.lock().await.get("one").unwrap().job.state,
            JobState::Ready
        );
        task.abort();
    })
    .await
    .unwrap();
}

async fn moon_start_collision_reply(request: axum::extract::Request) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let _ = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    if method != Method::GET {
        return StatusCode::CONFLICT.into_response();
    }
    let result = match path.as_str() {
        "/server/info" => {
            json!({"klippy_connected":true,"klippy_state":"ready","moonraker_version":"synthetic"})
        }
        "/printer/info" => {
            json!({"state":"ready","hostname":"synthetic","software_version":"synthetic"})
        }
        "/printer/objects/list" => {
            json!({"objects":["webhooks","print_stats","virtual_sdcard","toolhead","configfile","mcu"]})
        }
        "/printer/objects/query" => json!({"eventtime":1,"status":{
            "webhooks":{"state":"ready"},"print_stats":{"state":"standby","filename":""},
            "virtual_sdcard":{"is_active":false},
            "toolhead":{"extruder":"extruder","axis_minimum":[0,0,0],"axis_maximum":[200,200,200]},
            "configfile":{"settings":{"extruder":{"nozzle_diameter":0.4},"mcu":{}},"config":{}},
            "mcu":{"mcu_version":"synthetic"}
        }}),
        "/server/history/list" => json!({"jobs":[]}),
        "/server/files/metadata" => json!({"filename":target().filename,"size":30}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(json!({"result":result})).into_response()
}

#[tokio::test]
async fn moonraker_dispatch_refuses_existing_staging_after_review() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut backend = empty();
        let config = crate::config::Printer {
            id:"test".into(), name:"Test".into(), model:"Test".into(),
            kind:Some("moonraker".into()),
            url:Some(format!("http://{}",listener.local_addr().unwrap())),
            ..Default::default()
        };
        backend.moonraker.insert("test".into(), Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()));
        backend.configs.push(config);
        backend.machines.insert("test".into(), Arc::new(Mutex::new(())));
        backend.stop_commands.insert("test".into(), Arc::new(Mutex::new(())));
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(any(moon_start_collision_reply))).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let mut p = target();
        let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
        p.path = dir.path().join("job.gcode");
        std::fs::write(&p.path, bytes).unwrap();
        p.digest = hash(bytes);
        p.profiles = backend.profiles("test").unwrap();
        let client = backend.moonraker.get("test").unwrap();
        p.info = client.review(&client.snapshot().await.unwrap()).await.unwrap();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        refused(backend.start_job(&mut p, &mut None).await,
            "Staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage.");
        task.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn queued_repetier_cancel_confirms_removal_without_stopping_machine() {
    let (backend, m, task) = mock().await;
    let mut p = target();
    p.attempted = true;
    p.history = json!({"job":9});
    *m.queued.lock().await = json!([{"id":9,"name":p.filename}]);
    *m.removal.lock().await = "remove".into();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    let job = backend.repetier_control(&mut p, "cancel").await.unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert_eq!(p.job.state, JobState::Cancelled);
    assert!(backend.tracked("one").await.unwrap().cancelling);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|a| !matches!(a.as_str(), "listPrinter" | "stateList" | "listJobs"))
            .cloned()
            .collect::<Vec<_>>(),
        vec!["removeJob"]
    );
    task.abort();
}

#[tokio::test]
async fn octoprint_review_and_active_cleanup_keep_staged_file() {
    let (backend, m, task) = octo_mock().await;
    let mut p = target();
    p.attempted = true;
    p.remote = Some(format!("local/{}", p.filename));
    p.job.state = JobState::Paused;
    *m.state.lock().await = "Paused".into();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    backend
        .review_action("resume", "test", Some("one"))
        .await
        .unwrap();
    p.job.state = JobState::Cancelled;
    p.staged = Some(p.filename.clone());
    backend.cleanup_staged(&mut p).await;
    assert_eq!(p.staged.as_deref(), Some(p.filename.as_str()));
    assert_eq!(
        p.job.detail.as_deref(),
        Some(
            "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
        )
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn octoprint_start_rejects_changed_machine_before_upload() {
    let (backend, m, task) = octo_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut p = target();
    p.path = dir.path().join("job.gcode");
    let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
    std::fs::write(&p.path, bytes).unwrap();
    p.digest = hash(bytes);
    p.profiles = backend.profiles("test").unwrap();
    backend.jobs.lock().await.insert("one".into(), p.clone());
    let mut guard = backend.machine("test").await.unwrap();
    refused(
        backend.start_octoprint(&mut p, &mut guard).await,
        "OctoPrint connection, version, build volume, or tooling changed. Prepare and review again.",
    );
    assert!(!p.attempted);
    assert!(p.staged.is_none());
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn octoprint_stop_requires_full_live_path_without_sending_cancel() {
    let (backend, m, task) = octo_mock().await;
    *m.state.lock().await = "Printing".into();
    *m.file.lock().await = Some(json!({"origin":"local","name":"external.gcode"}));
    not_sent(
        backend
            .stop_live("test", "local/external.gcode", "external.gcode", None)
            .await,
        "Live file path is missing. Read fresh status before Stop.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn duet_cleanup_preserves_owned_staging_with_invalid_saved_filename() {
    let (backend, m, task) = duet_dispatch_mock().await;
    let mut p = target();
    p.job.state = JobState::Cancelled;
    p.staged = Some(p.filename.clone());
    p.filename = "foreign.gcode".into();
    backend.cleanup_staged(&mut p).await;
    assert!(p.staged.is_some());
    assert_eq!(
        p.job.detail.as_deref(),
        Some(
            "Staged file cleanup is unconfirmed. Inspect printer storage and remove the staged file when it is no longer live."
        )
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
async fn octoprint_history_without_outcome_preserves_tracked_state() {
    let (backend, m, task) = octo_mock().await;
    *m.cancel_completes.lock().await = true;
    *m.history_missing_outcome.lock().await = true;
    *m.history_date.lock().await = 2;
    let mut p = target();
    p.attempted = true;
    p.remote = Some(format!("local/{}", p.filename));
    p.job.state = JobState::Printing;
    p.history = json!({"date":1,"success":true});
    backend.reconcile_octoprint(&mut p).await.unwrap();
    assert_eq!(p.job.state, JobState::Printing);
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    task.abort();
}

#[tokio::test]
async fn prusalink_upload_failures_do_not_retry_start_or_hide_cleanup_uncertainty() {
    for mode in ["cleanup", "identity", "authentication"] {
        let (backend, m, task) = prusa_mock().await;
        *m.upload_mode.lock().await = mode.into();
        if mode == "cleanup" {
            *m.delete_code.lock().await = StatusCode::CONFLICT;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut p = target();
        let bytes = b"; nozzle_diameter = 0.4\nG1 X0\n";
        p.path = dir.path().join("job.gcode");
        std::fs::write(&p.path, bytes).unwrap();
        p.digest = hash(bytes);
        p.profiles = backend.profiles("test").unwrap();
        p.info = backend
            .review_info(backend.client("test").unwrap())
            .await
            .unwrap();
        backend.jobs.lock().await.insert("one".into(), p.clone());
        let mut guard = backend.machine("test").await.unwrap();
        let result = backend.start_job(&mut p, &mut guard).await;
        match mode {
            "cleanup" => refused(
                result,
                "Upload failed and cleanup is not confirmed. Inspect printer storage and remove the staged file before preparing again. No print was started.",
            ),
            "identity" => refused(
                result,
                "Machine identity, firmware, or tooling changed during upload. Prepare and review again.",
            ),
            _ => assert!(matches!(result, Err(Error::Authentication))),
        }
        let requests = m.requests.lock().await;
        assert_eq!(
            requests
                .iter()
                .filter(|(method, _)| *method == Method::PUT)
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|(method, _)| *method == Method::POST)
                .count(),
            usize::from(mode == "authentication")
        );
        assert_eq!(
            requests
                .iter()
                .filter(|(method, _)| *method == Method::DELETE)
                .count(),
            usize::from(mode == "cleanup")
        );
        assert_eq!(p.attempted, mode == "authentication");
        task.abort();
    }
}

#[tokio::test]
async fn terminal_status_defers_cleanup_while_start_holds_machine() {
    let mut backend = empty();
    let machine = Arc::new(tokio::sync::Mutex::new(()));
    backend.machines.insert("test".into(), machine.clone());
    let mut prepared = target();
    prepared.job.state = JobState::Cancelled;
    prepared.staged = Some("/synthetic/staged".into());
    backend.jobs.lock().await.insert("one".into(), prepared);
    let _start = machine.lock().await;
    let job = tokio::time::timeout(std::time::Duration::from_secs(30), backend.job("one"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert!(backend
        .jobs
        .lock()
        .await
        .get("one")
        .unwrap()
        .staged
        .is_some());
}

// Exercise the default replies through the production parsers before any
// scenario-specific mutations. Missing telemetry must fail this contract.
#[tokio::test]
async fn branch_printer_defaults_are_live_and_idle() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let (backend, _, task) = mock().await;
        assert_eq!(
            backend.repetier["test"]
                .snapshot()
                .await
                .unwrap()
                .printer
                .state,
            PrinterState::Idle
        );
        task.abort();
        let (backend, _, task) = prusa_mock().await;
        assert_eq!(
            backend
                .client("test")
                .unwrap()
                .snapshot()
                .await
                .unwrap()
                .printer
                .state,
            PrinterState::Idle
        );
        task.abort();
        let (backend, _, task) = octo_mock().await;
        assert_eq!(
            backend.octoprint["test"]
                .snapshot()
                .await
                .unwrap()
                .printer
                .state,
            PrinterState::Idle
        );
        task.abort();
        let (backend, _, task) = duet_dispatch_mock().await;
        assert_eq!(
            backend.duet["test"].snapshot().await.unwrap().printer.state,
            PrinterState::Idle
        );
        task.abort();
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn slow_stop_identity_reads_have_fixed_budgets() {
    use std::time::Duration;
    let clock = stop_clock_driver();
    for interval in [5, 30] {
        let (backend, mock, server) = stop_octo_mock().await;
        mock.slow.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut safety = crate::safety::Safety::new(Arc::new(backend));
        // Exercise both supported poll interval extremes without changing acceptance.
        safety = safety.timing(
            Arc::new(crate::simulated::WallClock),
            Duration::from_secs(interval),
            Duration::from_secs(900),
        );
        let began = tokio::time::Instant::now();
        let read = tokio::spawn(async move { safety.control_printer("test").await });
        let boundary_deadline = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < boundary_deadline {
            if !mock.requests.lock().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!mock.requests.lock().await.is_empty());
        tokio::time::advance(Duration::from_secs(4)).await;
        stop_pump_until(|| read.is_finished()).await;
        match read.await.unwrap() {
            Ok(printer) => assert_eq!(printer.state, PrinterState::Offline),
            Err(error) => assert!(matches!(error, Error::Unavailable)),
        }
        assert!(began.elapsed() <= Duration::from_secs(4));
        assert!(mock
            .requests
            .lock()
            .await
            .iter()
            .all(|method| *method == Method::GET));
        server.abort();
    }
    clock.abort();
}

#[tokio::test]
async fn snapmaker_u1_stop_bypasses_pending_machine_command() {
    for scenario in ["confirmed"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = Arc::new(StopMoon {
            phase: Mutex::new(0),
            scenario,
            commands: Mutex::new(0),
        });
        let mut backend = empty();
        let p = crate::config::Printer {
            id: "test".into(),
            name: "Test".into(),
            model: "Test".into(),
            kind: Some("snapmaker-u1".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            ..Default::default()
        };
        backend.moonraker.insert(
            "test".into(),
            Arc::new(crate::moonraker::Client::new(p.clone()).unwrap()),
        );
        backend.configs.push(p);
        backend
            .machines
            .insert("test".into(), Arc::new(Mutex::new(())));
        backend
            .stop_commands
            .insert("test".into(), Arc::new(Mutex::new(())));
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let app = Router::new()
            .fallback(any({
                let entered = entered.clone();
                let release = release.clone();
                move |state: State<Arc<StopMoon>>, request: axum::extract::Request| {
                    let entered = entered.clone();
                    let release = release.clone();
                    let first = first.clone();
                    async move {
                        if request.uri().path() == "/server/files/metadata"
                            && first.swap(false, std::sync::atomic::Ordering::SeqCst)
                        {
                            entered.notify_one();
                            release.notified().await;
                        }
                        stop_moon_reply(state, request).await
                    }
                }
            }))
            .with_state(m.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let polling = backend.moonraker.get("test").unwrap().clone();
        let poll = tokio::spawn(async move { polling.snapshot().await });
        tokio::time::timeout(std::time::Duration::from_secs(15), entered.notified())
            .await
            .unwrap();
        let machine = backend.machines.get("test").unwrap().clone();
        let _held = machine.lock().await;
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            backend.stop_live("test", "A", "external.gcode", None),
        )
        .await
        .unwrap();
        if matches!(scenario, "identity" | "name" | "fresh_history") {
            not_sent(result, "The live job changed. Confirm Stop again.");
            assert_eq!(*m.commands.lock().await, 0);
        } else if scenario == "confirmed" {
            assert_eq!(result.unwrap().state, PrinterState::Idle);
            assert_eq!(*m.commands.lock().await, 1);
        } else {
            refused(
                result,
                "Stop is not confirmed after waiting. Read fresh status; do not repeat the command.",
            );
            assert_eq!(*m.commands.lock().await, 1);
        }
        release.notify_one();
        let _ = poll.await.unwrap();
        task.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn snapmaker_monitoring_stop_refuses_before_shared_locks_or_network() {
    for kind in ["snapmaker-2", "snapmaker-j1"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut backend = empty();
        let config = crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            host: Some("127.0.0.1".into()),
            port: Some(listener.local_addr().unwrap().port()),
            ..Default::default()
        };
        let client = Arc::new(crate::snapmaker::Client::new(config.clone()).unwrap());
        let message = if kind == "snapmaker-2" {
            crate::snapmaker::MONITORING_2
        } else {
            crate::snapmaker::MONITORING_J1
        };
        backend.snapmaker.insert("test".into(), client);
        backend.configs.push(config);
        let machine = Arc::new(Mutex::new(()));
        let stop = Arc::new(Mutex::new(()));
        backend.machines.insert("test".into(), machine.clone());
        backend.stop_commands.insert("test".into(), stop.clone());
        let _machine = machine.lock().await;
        let _stop = stop.lock().await;
        let _jobs = backend.jobs.lock().await;
        not_sent(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                backend.stop_live("test", "A", "external.gcode", None),
            )
            .await
            .unwrap(),
            message,
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }
}

// Stop's lock budget is shared by every supported backend, before backend I/O.
#[tokio::test(start_paused = true)]
async fn stop_lock_deadline_for_each_backend() {
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "duet",
        "bambu",
        "elegoo-sdcp",
    ] {
        let mut backend = empty();
        backend.configs.push(crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            ..Default::default()
        });
        let lock = Arc::new(Mutex::new(()));
        backend.stop_commands.insert("test".into(), lock.clone());
        let held = lock.lock().await;
        let result = crate::stop_deadline::run(async { backend.stop_machine("test").await }).await;
        not_sent(
            result,
            "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
        );
        assert!(lock.try_lock().is_err(), "{kind}");
        drop(held);
    }
}

// Keep virtual time under the test's control while loopback I/O is scheduled.
fn stop_clock_driver() -> tokio::task::JoinHandle<()> {
    tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    })
}
async fn stop_pump_until(mut ready: impl FnMut() -> bool) {
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if ready() {
            return;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        ready(),
        "Synthetic peer did not reach the requested boundary"
    );
}

#[tokio::test(start_paused = true)]
async fn prusalink_stop_identity_deadline_sends_no_delete() {
    let clock = stop_clock_driver();
    let (backend, m, server) = prusa_mock().await;
    let held = m.detail.lock().await;
    let stop =
        tokio::spawn(async move { backend.stop_live("test", "7", "external.gcode", None).await });
    // A request logged by the peer proves that this is an identity read, not lock waiting.
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if !m.requests.lock().await.is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!m.requests.lock().await.is_empty());
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    stop_pump_until(|| stop.is_finished()).await;
    not_sent(
        stop.await.unwrap(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    drop(held);
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn octoprint_stop_identity_deadline_sends_no_cancel() {
    let clock = stop_clock_driver();
    let (backend, m, server) = stop_octo_mock().await;
    m.slow.store(true, std::sync::atomic::Ordering::SeqCst);
    let stop = tokio::spawn(async move {
        backend
            .stop_live(
                "test",
                "local/external.gcode",
                "external.gcode",
                Some("external.gcode"),
            )
            .await
    });
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if !m.requests.lock().await.is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!m.requests.lock().await.is_empty());
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    stop_pump_until(|| stop.is_finished()).await;
    not_sent(
        stop.await.unwrap(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn prusalink_stop_sent_before_deadline_keeps_reply_and_reconciliation() {
    let clock = stop_clock_driver();
    let (backend, m, server) = prusa_mock().await;
    *m.detail.lock().await = "PRINTING".into();
    *m.identity.lock().await = Some(7);
    let lock = backend.stop_commands["test"].clone();
    let held = lock.lock().await;
    let reply = m.delete_code.lock().await;
    let name = m.name.clone();
    let stop = tokio::spawn(async move { backend.stop_live("test", "7", &name, None).await });
    // Poll the Stop future before advancing its budget.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(std::time::Duration::from_millis(3999)).await;
    drop(held);
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if m.requests
            .lock()
            .await
            .iter()
            .any(|(method, _)| *method == Method::DELETE)
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, _)| *method == Method::DELETE)
            .count(),
        1
    );
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    drop(reply);
    stop_pump_until(|| stop.is_finished()).await;
    assert_eq!(stop.await.unwrap().unwrap().state, PrinterState::Idle);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(method, _)| *method == Method::DELETE)
            .count(),
        1
    );
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn duet_pause_reply_is_not_cut_off_by_stop_deadline() {
    let clock = stop_clock_driver();
    let (backend, m, server) = duet_dispatch_mock().await;
    let identity = "0:/gcodes/external.gcode";
    m.model.lock().await["state"]["status"] = json!("processing");
    m.model.lock().await["job"] = json!({"file":{"fileName":identity}});
    let held = m.command_mode.lock().await;
    let stop = tokio::spawn(async move {
        crate::stop_deadline::run(backend.stop_duet(
            backend.duet.get("test").unwrap(),
            identity,
            "external.gcode",
        ))
        .await
    });
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if m.requests
            .lock()
            .await
            .iter()
            .any(|(_, path)| path == "/machine/code")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        1
    );
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    assert!(
        !stop.is_finished(),
        "An already sent pause must retain its reply"
    );
    drop(held);
    stop_pump_until(|| stop.is_finished()).await;
    // The preliminary pause reached the printer, so the outcome must never say nothing was sent.
    let result = stop.await.unwrap();
    assert!(
        matches!(result, Err(ref error) if !matches!(error, Error::NotSent(_))),
        "{result:?}"
    );
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        1
    );
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn duet_stop_identity_deadline_sends_no_gcode() {
    let clock = stop_clock_driver();
    let (backend, m, server) = duet_dispatch_mock().await;
    let held = m.model.lock().await;
    let stop = tokio::spawn(async move {
        backend
            .stop_live("test", "0:/gcodes/external.gcode", "external.gcode", None)
            .await
    });
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if m.requests
            .lock()
            .await
            .iter()
            .any(|(_, path)| path == "/machine/model")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .any(|(_, path)| path == "/machine/model"));
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    stop_pump_until(|| stop.is_finished()).await;
    not_sent(
        stop.await.unwrap(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
    );
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(_, path)| path != "/machine/code"));
    drop(held);
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn http_stop_command_locks_expire_without_network_requests() {
    let clock = stop_clock_driver();
    for octo in [false, true] {
        let (backend, server, requests) = if octo {
            let (backend, m, server) = stop_octo_mock().await;
            (backend, server, EitherStopRequests::Octo(m))
        } else {
            let (backend, m, server) = prusa_mock().await;
            (backend, server, EitherStopRequests::Prusa(m))
        };
        let lock = backend.stop_commands["test"].clone();
        let held = lock.lock().await;
        let stop =
            tokio::spawn(
                async move { backend.stop_live("test", "7", "external.gcode", None).await },
            );
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(std::time::Duration::from_secs(4)).await;
        stop_pump_until(|| stop.is_finished()).await;
        not_sent(
            stop.await.unwrap(),
            "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
        );
        match requests {
            EitherStopRequests::Octo(m) => assert!(m.requests.lock().await.is_empty()),
            EitherStopRequests::Prusa(m) => assert!(m.requests.lock().await.is_empty()),
        }
        drop(held);
        server.abort();
    }
    clock.abort();
}
enum EitherStopRequests {
    Octo(Arc<StopOctoMock>),
    Prusa(Arc<PrusaMock>),
}

#[tokio::test(start_paused = true)]
async fn moonraker_stop_deadline_at_identity_lock_and_send_boundaries() {
    for scenario in ["identity", "lock", "sent"] {
        let clock = stop_clock_driver();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = Arc::new(StopMoon {
            phase: Mutex::new(0),
            scenario: "confirmed",
            commands: Mutex::new(0),
        });
        let entered = Arc::new(tokio::sync::Notify::new());
        let app = Router::new()
            .fallback(any({
                let entered = entered.clone();
                move |state: State<Arc<StopMoon>>, request: axum::extract::Request| {
                    let entered = entered.clone();
                    async move {
                        if request.uri().path() == "/printer/print/cancel" || scenario == "identity"
                        {
                            entered.notify_one();
                        }
                        stop_moon_reply(state, request).await
                    }
                }
            }))
            .with_state(m.clone());
        let mut backend = empty();
        let config = crate::config::Printer {
            id: "test".into(),
            kind: Some("moonraker".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            ..Default::default()
        };
        backend.moonraker.insert(
            "test".into(),
            Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()),
        );
        backend.configs.push(config);
        let lock = Arc::new(Mutex::new(()));
        backend.stop_commands.insert("test".into(), lock.clone());
        let held = lock.lock().await;
        let identity = if scenario == "identity" {
            Some(m.phase.lock().await)
        } else {
            None
        };
        let reply = if scenario == "sent" {
            Some(m.commands.lock().await)
        } else {
            None
        };
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let stop =
            tokio::spawn(
                async move { backend.stop_live("test", "A", "external.gcode", None).await },
            );
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        if scenario == "sent" {
            tokio::time::advance(std::time::Duration::from_millis(3999)).await;
        }
        if scenario != "lock" {
            drop(held);
            entered.notified().await;
        } else {
            // Keep the guard until the refusal has completed.
            tokio::time::advance(std::time::Duration::from_secs(4)).await;
            stop_pump_until(|| stop.is_finished()).await;
            drop(held);
        }
        if scenario == "sent" {
            // Past Stop's four seconds, but inside the HTTP request's own four-second limit.
            tokio::time::advance(std::time::Duration::from_secs(2)).await;
        } else if scenario != "lock" {
            tokio::time::advance(std::time::Duration::from_secs(4)).await;
        }
        if scenario == "sent" {
            assert!(!stop.is_finished());
            drop(reply);
            stop_pump_until(|| stop.is_finished()).await;
            assert_eq!(stop.await.unwrap().unwrap().state, PrinterState::Idle);
            assert_eq!(*m.commands.lock().await, 1);
        } else {
            stop_pump_until(|| stop.is_finished()).await;
            not_sent(
                stop.await.unwrap(),
                "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
            );
            assert_eq!(*m.commands.lock().await, 0);
        }
        drop(identity);
        server.abort();
        clock.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn octoprint_stop_sent_before_deadline_reconciles_once() {
    let clock = stop_clock_driver();
    let (backend, m, server) = stop_octo_mock().await;
    *m.state.lock().await = "Printing".into();
    *m.jobs.lock().await = [octo_job("external.gcode", "external.gcode", "local")].into();
    *m.after_cancel.lock().await = Some(("Operational".into(), json!({"date":11,"success":false})));
    let reply = m.after_cancel.lock().await;
    let lock = backend.stop_commands["test"].clone();
    let held = lock.lock().await;
    let stop = tokio::spawn(async move {
        backend
            .stop_live(
                "test",
                "local/external.gcode",
                "external.gcode",
                Some("external.gcode"),
            )
            .await
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(std::time::Duration::from_millis(3999)).await;
    drop(held);
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if m.requests.lock().await.contains(&Method::POST) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(m.requests.lock().await.contains(&Method::POST));
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    drop(reply);
    stop_pump_until(|| stop.is_finished()).await;
    assert_eq!(stop.await.unwrap().unwrap().state, PrinterState::Idle);
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|method| **method == Method::POST)
            .count(),
        1
    );
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn confirmed_stop_lock_deadline_precedes_io_for_every_printer_kind() {
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "duet-sbc",
        "bambu",
        "elegoo-sdcp",
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut backend = empty();
        backend.configs.push(crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            lan_control: true,
            profile: Some("resin".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            host: Some("127.0.0.1".into()),
            port: Some(listener.local_addr().unwrap().port()),
            ..Default::default()
        });
        let lock = Arc::new(Mutex::new(()));
        backend.stop_commands.insert("test".into(), lock.clone());
        let held = lock.lock().await;
        not_sent(
            backend
                .stop_live("test", "task", "external.gcode", None)
                .await,
            "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
        );
        assert!(lock.try_lock().is_err(), "{kind}");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), listener.accept())
                .await
                .is_err(),
            "{kind}"
        );
        drop(held);
    }
}

#[tokio::test(start_paused = true)]
async fn duet_stop_sent_before_deadline_keeps_reply_and_terminal_identity() {
    let clock = stop_clock_driver();
    let (backend, m, server) = duet_dispatch_mock().await;
    let identity = "0:/gcodes/external.gcode";
    m.model.lock().await["state"]["status"] = json!("paused");
    m.model.lock().await["job"] = json!({"file":{"fileName":identity},"lastFileName":identity});
    *m.command_mode.lock().await = "ended".into();
    let held = m.command_mode.lock().await;
    let stop = tokio::spawn(async move {
        crate::stop_deadline::run(async {
            tokio::time::sleep(std::time::Duration::from_millis(3999)).await;
            backend
                .stop_duet(
                    backend.duet.get("test").unwrap(),
                    identity,
                    "external.gcode",
                )
                .await
        })
        .await
    });
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(std::time::Duration::from_millis(3999)).await;
    let boundary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < boundary_deadline {
        if m.requests
            .lock()
            .await
            .iter()
            .any(|(_, path)| path == "/machine/code")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .any(|(_, path)| path == "/machine/code"));
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(!stop.is_finished());
    drop(held);
    stop_pump_until(|| stop.is_finished()).await;
    stop.await.unwrap().unwrap();
    assert_eq!(
        m.requests
            .lock()
            .await
            .iter()
            .filter(|(_, path)| path == "/machine/code")
            .count(),
        1
    );
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn confirmed_cancel_lock_deadline_precedes_io_for_each_cancel_backend() {
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "snapmaker-u1",
        "duet",
        "duet-sbc",
        "repetier",
        "bambu",
    ] {
        for state in [JobState::Printing, JobState::Paused] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut backend = empty();
            backend.configs.push(crate::config::Printer {
                id: "test".into(),
                kind: Some(kind.into()),
                lan_control: true,
                url: Some(format!("http://{}", listener.local_addr().unwrap())),
                ..Default::default()
            });
            let lock = Arc::new(Mutex::new(()));
            backend.stop_commands.insert("test".into(), lock.clone());
            backend
                .machines
                .insert("test".into(), Arc::new(Mutex::new(())));
            let mut job = target();
            job.attempted = true;
            job.job.state = state;
            backend.jobs.lock().await.insert("one".into(), job);
            let held = lock.lock().await;
            let began = tokio::time::Instant::now();
            not_sent(
                backend.cancel("one").await,
                "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
            );
            assert_eq!(began.elapsed(), std::time::Duration::from_secs(4), "{kind}");
            assert!(lock.try_lock().is_err(), "{kind}");
            drop(held);
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(1), listener.accept())
                    .await
                    .is_err(),
                "{kind}"
            );
            assert!(!backend.tracked("one").await.unwrap().cancelling);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn refused_cancel_finishes_slow_save_after_deadline() {
    refused_dispatch_finishes_slow_save(false).await;
}

#[tokio::test(start_paused = true)]
async fn refused_stop_finishes_slow_save_after_deadline() {
    refused_dispatch_finishes_slow_save(true).await;
}

async fn refused_dispatch_finishes_slow_save(stop: bool) {
    let clock = stop_clock_driver();
    let (mut backend, m, server) = prusa_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs.json");
    backend.store = Some(path.clone());
    *m.identity.lock().await = Some(7);
    *m.detail.lock().await = if stop { "PAUSED" } else { "IDLE" }.into();
    if stop {
        *m.after_status.lock().await = Some("IDLE".into());
    }
    let mut job = target();
    job.attempted = true;
    job.remote = Some("7".into());
    job.job.state = JobState::Printing;
    backend.jobs.lock().await.insert("one".into(), job);
    let began = tokio::time::Instant::now();
    let backend = Arc::new(backend);
    let entered = Arc::new(tokio::sync::Notify::new());
    let worker_backend = backend.clone();
    let name = m.name.clone();
    let worker_entered = entered.clone();
    let mut worker = tokio::spawn(async move {
        let backend = worker_backend;
        TEST_PUBLISH_DELAY
            .scope((std::time::Duration::from_secs(8), worker_entered), async {
                if stop {
                    backend
                        .stop_live("test", "7", &name, None)
                        .await
                        .map(|_| ())
                } else {
                    backend.cancel("one").await.map(|_| ())
                }
            })
            .await
    });
    // Every checkpoint is delayed, including the second post-cleanup save.
    let result = loop {
        tokio::select! {
            result = &mut worker => break result.unwrap(),
            _ = entered.notified() => {
                tokio::time::advance(std::time::Duration::from_secs(8)).await;
            }
        }
    };
    // A slow save never spends Stop's four seconds: the status read before Stop saves nothing.
    not_sent(
        result,
        "Printer readiness is unknown or this transition is unavailable. Read fresh status.",
    );
    assert!(began.elapsed() >= std::time::Duration::from_secs(8));
    let saved: BTreeMap<String, Prepared> =
        serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    let job = saved.get("one").unwrap();
    assert_eq!(job.job.state, JobState::Printing);
    assert_eq!(job.job.seconds_left, None);
    assert_eq!(job.remote.as_deref(), Some("7"));
    assert!(!job.cancelling);
    assert!(backend.stop_commands["test"].try_lock().is_ok());
    assert!(backend.machines["test"].try_lock().is_ok());
    assert!(m
        .requests
        .lock()
        .await
        .iter()
        .all(|(method, _)| *method == Method::GET));
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn moonraker_stop_and_running_cancel_expire_behind_another_command() {
    const MESSAGE: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
    for action in ["stop", "cancel"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = crate::config::Printer {
            id: "test".into(),
            kind: Some("moonraker".into()),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            ..Default::default()
        };
        let mut backend = empty();
        backend.moonraker.insert(
            "test".into(),
            Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()),
        );
        backend.configs.push(config);
        // Cancel takes the printer's machine lock before it waits for the Stop lock.
        backend
            .machines
            .insert("test".into(), Arc::new(Mutex::new(())));
        let lock = Arc::new(Mutex::new(()));
        backend.stop_commands.insert("test".into(), lock.clone());
        let mut job = target();
        job.attempted = true;
        job.job.state = JobState::Printing;
        job.remote = Some("A".into());
        backend.jobs.lock().await.insert("one".into(), job);
        // A competing command owns the same mutex until after the refusal.
        let held = lock.lock().await;
        let began = tokio::time::Instant::now();
        let result = if action == "stop" {
            backend
                .stop_live("test", "A", "external.gcode", None)
                .await
                .map(|_| ())
        } else {
            backend.cancel("one").await.map(|_| ())
        };
        match result {
            Err(Error::NotSent(message)) => assert_eq!(message, MESSAGE, "{action}"),
            other => panic!("{action}: expected not sent, got {other:?}"),
        }
        assert!(began.elapsed() >= std::time::Duration::from_secs(4));
        assert!(lock.try_lock().is_err());
        assert_eq!(
            backend.jobs.lock().await["one"].job.state,
            JobState::Printing
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), listener.accept())
                .await
                .is_err()
        );
        drop(held);
    }
}

#[tokio::test(start_paused = true)]
async fn pause_resume_lock_deadline_for_each_control_backend() {
    for kind in [
        "prusalink",
        "octoprint",
        "moonraker",
        "snapmaker-u1",
        "duet",
        "duet-sbc",
        "bambu",
    ] {
        for action in ["pause", "resume"] {
            for transition in [true, false] {
                let mut backend = empty();
                backend.configs.push(crate::config::Printer {
                    id: "test".into(),
                    kind: Some(kind.into()),
                    lan_control: true,
                    resume_commissioned: true,
                    ..Default::default()
                });
                backend.transitions.insert("test".into(), Mutex::new(()));
                let machine = Arc::new(Mutex::new(()));
                backend.machines.insert("test".into(), machine.clone());
                let held = if transition {
                    backend.transitions.get("test").unwrap().lock().await
                } else {
                    machine.lock().await
                };
                let began = tokio::time::Instant::now();
                let result = if action == "pause" {
                    backend.pause("test").await
                } else {
                    backend.resume("test").await
                };
                not_sent(
                    result,
                    "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                );
                assert_eq!(
                    began.elapsed(),
                    std::time::Duration::from_secs(4),
                    "{kind} {action} transition={transition}"
                );
                drop(held);
                // Releasing the lock cannot revive the expired operation.
                assert!(machine.try_lock().is_ok());
                assert!(backend.transitions.get("test").unwrap().try_lock().is_ok());
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn unsupported_pause_resume_do_not_wait_for_command_locks() {
    for kind in ["repetier", "elegoo-sdcp", "snapmaker-2", "snapmaker-j1"] {
        let mut backend = empty();
        backend.configs.push(crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            ..Default::default()
        });
        backend.transitions.insert("test".into(), Mutex::new(()));
        let held = backend.transitions.get("test").unwrap().lock().await;
        let began = tokio::time::Instant::now();
        assert!(
            matches!(backend.pause("test").await, Err(Error::NotSent(_))),
            "{kind}"
        );
        assert!(
            matches!(backend.resume("test").await, Err(Error::NotSent(_))),
            "{kind}"
        );
        assert_eq!(began.elapsed(), std::time::Duration::ZERO, "{kind}");
        drop(held);
    }
}

// A shared response refusal is local only at the read-only preflight boundary.
// The same response after dispatch must retain its uncertain-delivery type.
#[tokio::test]
async fn repetier_read_refusal_is_not_sent_but_command_reply_stays_refused() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().fallback(any({
        let requests = requests.clone();
        move |request: axum::extract::Request| {
            let requests = requests.clone();
            async move {
                requests.lock().await.push(request.method().clone());
                let _ = axum::body::to_bytes(request.into_body(), 4096)
                    .await
                    .unwrap();
                Json(json!({"error":"Synthetic refusal"}))
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut backend, _, old_server) = mock().await;
    old_server.abort();
    let mut config = backend.configs.first().unwrap().clone();
    config.url = Some(format!("http://{address}"));
    backend.repetier.insert(
        "test".into(),
        Arc::new(crate::repetier::Client::new(config).unwrap()),
    );
    let mut p = target();
    not_sent(
        backend.repetier_control(&mut p, "cancel").await,
        "Repetier-Server refused the request. Read fresh status before another action.",
    );
    assert!(!requests.lock().await.is_empty());
    assert!(requests
        .lock()
        .await
        .iter()
        .all(|method| *method == Method::GET));
    refused(
        backend.repetier["test"]
            .command("stopJob", json!({}), true)
            .await,
        "Repetier-Server refused the request. Read fresh status before another action.",
    );
    assert_eq!(requests.lock().await.last(), Some(&Method::POST));
    server.abort();
}

#[tokio::test]
async fn proxy_refusals_send_no_control_request_for_each_http_backend() {
    for kind in ["prusalink", "octoprint", "moonraker", "duet", "repetier"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = crate::config::Printer {
            // Only PrusaLink accepts an HTTP proxy for an http:// printer; the proxy
            // refuses the tunnel before any TLS starts.
            url: Some(format!("https://{}", listener.local_addr().unwrap())),
            api_key: Some("synthetic-key".into()),
            slug: Some("bench".into()),
            proxy: Some(crate::proxy::test_proxy::spawn(None, 403, false).await),
            ..Default::default()
        };
        let result = match kind {
            "prusalink" => crate::prusalink::Client::new(config)
                .unwrap()
                .request(Method::DELETE, "/api/v1/job/1", Bytes::new(), false)
                .await
                .map(|_| ()),
            "octoprint" => {
                crate::octoprint::Client::new(config)
                    .unwrap()
                    .command("/api/job", json!({"command":"cancel"}))
                    .await
            }
            "moonraker" => {
                crate::moonraker::Client::new(config)
                    .unwrap()
                    .command("/printer/print/cancel")
                    .await
            }
            "duet" => {
                let mut config = config;
                config.api_key = None;
                config.slug = None;
                crate::duet::Client::new(config).unwrap().gcode("M0").await
            }
            _ => crate::repetier::Client::new(config)
                .unwrap()
                .command("stopJob", json!({}), true)
                .await
                .map(|_| ()),
        };
        assert!(
            matches!(result, Err(Error::NotSent(_))),
            "{kind}: {result:?}"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "{kind} connected to the synthetic printer"
        );
    }
}

#[tokio::test]
async fn read_only_control_preflight_refusals_never_reach_the_printer() {
    for kind in ["prusalink", "octoprint", "moonraker", "duet", "repetier"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            // Only PrusaLink accepts an HTTP proxy for an http:// printer; the proxy
            // refuses the tunnel before any TLS starts.
            url: Some(format!("https://{}", listener.local_addr().unwrap())),
            api_key: Some("synthetic-key".into()),
            slug: Some("bench".into()),
            proxy: Some(crate::proxy::test_proxy::spawn(None, 403, false).await),
            ..Default::default()
        };
        let mut backend = empty();
        match kind {
            "prusalink" => {
                backend.clients.push(Some(Arc::new(
                    crate::prusalink::Client::new(config.clone()).unwrap(),
                )));
            }
            "octoprint" => {
                backend.octoprint.insert(
                    "test".into(),
                    Arc::new(crate::octoprint::Client::new(config.clone()).unwrap()),
                );
            }
            "moonraker" => {
                backend.moonraker.insert(
                    "test".into(),
                    Arc::new(crate::moonraker::Client::new(config.clone()).unwrap()),
                );
            }
            "duet" => {
                config.api_key = None;
                config.slug = None;
                backend.duet.insert(
                    "test".into(),
                    Arc::new(crate::duet::Client::new(config.clone()).unwrap()),
                );
            }
            _ => {
                backend.repetier.insert(
                    "test".into(),
                    Arc::new(crate::repetier::Client::new(config.clone()).unwrap()),
                );
            }
        }
        backend.configs.push(config);
        let mut p = target();
        let result = backend.dispatch_control(&mut p, "cancel", &mut None).await;
        assert!(
            matches!(result, Err(Error::NotSent(_))),
            "{kind}: {result:?}"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn prusalink_pause_resume_identity_and_send_deadlines() {
    for action in ["pause", "resume"] {
        for slow_identity in [true, false] {
            let clock = stop_clock_driver();
            let (backend, m, server) = prusa_mock().await;
            let mut p = target();
            p.attempted = true;
            p.job.state = if action == "pause" {
                JobState::Printing
            } else {
                JobState::Paused
            };
            *m.identity.lock().await = Some(7);
            p.remote = Some("7".into());
            *m.detail.lock().await = if action == "pause" {
                "PRINTING"
            } else {
                "PAUSED"
            }
            .into();
            backend.jobs.lock().await.insert("one".into(), p.clone());
            let identity = if slow_identity {
                Some(m.detail.lock().await)
            } else {
                None
            };
            let reply = if slow_identity {
                None
            } else {
                Some(m.delete_code.lock().await)
            };
            let operation = tokio::spawn(async move {
                crate::stop_deadline::control(async {
                    tokio::time::sleep(std::time::Duration::from_millis(3999)).await;
                    backend.dispatch_control(&mut p, action, &mut None).await
                })
                .await
            });
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(std::time::Duration::from_millis(3999)).await;
            let boundary = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                let reached = if slow_identity {
                    !m.requests.lock().await.is_empty()
                } else {
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|(method, path)| {
                            let _ = (method, path);
                            *method == Method::PUT
                        })
                        .count()
                        == 1
                };
                if reached {
                    break;
                }
                assert!(
                    std::time::Instant::now() < boundary,
                    "{action} peer boundary"
                );
                tokio::task::yield_now().await;
            }
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            if slow_identity {
                stop_pump_until(|| operation.is_finished()).await;
                not_sent(
                    operation.await.unwrap(),
                    "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                );
                assert_eq!(
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|(method, path)| {
                            let _ = (method, path);
                            *method == Method::PUT
                        })
                        .count(),
                    0
                );
            } else {
                assert!(!operation.is_finished());
                drop(reply);
                stop_pump_until(|| operation.is_finished()).await;
                assert_eq!(
                    operation.await.unwrap().unwrap().state,
                    if action == "pause" {
                        JobState::Paused
                    } else {
                        JobState::Printing
                    }
                );
                assert_eq!(
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|(method, path)| {
                            let _ = (method, path);
                            *method == Method::PUT
                        })
                        .count(),
                    1
                );
            }
            drop(identity);
            server.abort();
            clock.abort();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn duet_pause_resume_identity_and_send_deadlines() {
    for kind in ["duet", "duet-sbc"] {
        for action in ["pause", "resume"] {
            for slow_identity in [true, false] {
                let clock = stop_clock_driver();
                let (backend, m, server) = duet_dispatch_mock_kind(kind).await;
                let mut p = target();
                p.attempted = true;
                p.job.state = if action == "pause" {
                    JobState::Printing
                } else {
                    JobState::Paused
                };
                m.model.lock().await["job"] =
                    json!({"file":{"fileName":crate::duet::staged_path(&p.filename)}});
                m.model.lock().await["state"]["status"] = json!(if action == "pause" {
                    "processing"
                } else {
                    "paused"
                });
                backend.jobs.lock().await.insert("one".into(), p.clone());
                let identity = if slow_identity {
                    Some(m.model.lock().await)
                } else {
                    None
                };
                let reply = if slow_identity {
                    None
                } else {
                    Some(m.command_mode.lock().await)
                };
                let operation = tokio::spawn(async move {
                    crate::stop_deadline::control(async {
                        tokio::time::sleep(std::time::Duration::from_millis(3999)).await;
                        backend.dispatch_control(&mut p, action, &mut None).await
                    })
                    .await
                });
                for _ in 0..100 {
                    tokio::task::yield_now().await;
                }
                tokio::time::advance(std::time::Duration::from_millis(3999)).await;
                let boundary = std::time::Instant::now() + std::time::Duration::from_secs(60);
                loop {
                    let reached = if slow_identity {
                        !m.requests.lock().await.is_empty()
                    } else {
                        m.requests
                            .lock()
                            .await
                            .iter()
                            .filter(|(method, path)| {
                                let _ = (method, path);
                                path == "/machine/code" || path == "/rr_gcode"
                            })
                            .count()
                            == 1
                    };
                    if reached {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < boundary,
                        "{action} peer boundary"
                    );
                    tokio::task::yield_now().await;
                }
                tokio::time::advance(std::time::Duration::from_secs(1)).await;
                if slow_identity {
                    stop_pump_until(|| operation.is_finished()).await;
                    not_sent(
                        operation.await.unwrap(),
                        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                    );
                    assert_eq!(
                        m.requests
                            .lock()
                            .await
                            .iter()
                            .filter(|(method, path)| {
                                let _ = (method, path);
                                path == "/machine/code" || path == "/rr_gcode"
                            })
                            .count(),
                        0
                    );
                } else {
                    assert!(!operation.is_finished());
                    drop(reply);
                    stop_pump_until(|| operation.is_finished()).await;
                    assert_eq!(
                        operation.await.unwrap().unwrap().state,
                        if action == "pause" {
                            JobState::Paused
                        } else {
                            JobState::Printing
                        }
                    );
                    assert_eq!(
                        m.requests
                            .lock()
                            .await
                            .iter()
                            .filter(|(method, path)| {
                                let _ = (method, path);
                                path == "/machine/code" || path == "/rr_gcode"
                            })
                            .count(),
                        1
                    );
                }
                drop(identity);
                server.abort();
                clock.abort();
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn octoprint_pause_resume_identity_and_send_deadlines() {
    for action in ["pause", "resume"] {
        for slow_identity in [true, false] {
            let clock = stop_clock_driver();
            let (backend, m, server) = stop_octo_mock().await;
            let mut p = target();
            p.attempted = true;
            p.job.state = if action == "pause" {
                JobState::Printing
            } else {
                JobState::Paused
            };
            p.remote = Some(format!("local/{}", p.filename));
            *m.state.lock().await = if action == "pause" {
                "Printing"
            } else {
                "Paused"
            }
            .into();
            *m.after_cancel.lock().await = Some((
                if action == "pause" {
                    "Paused"
                } else {
                    "Printing"
                }
                .into(),
                json!({}),
            ));
            backend.jobs.lock().await.insert("one".into(), p.clone());
            let identity = if slow_identity {
                Some(m.state.lock().await)
            } else {
                None
            };
            let reply = if slow_identity {
                None
            } else {
                Some(m.after_cancel.lock().await)
            };
            let operation = tokio::spawn(async move {
                crate::stop_deadline::control(async {
                    tokio::time::sleep(std::time::Duration::from_millis(3999)).await;
                    backend.dispatch_control(&mut p, action, &mut None).await
                })
                .await
            });
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(std::time::Duration::from_millis(3999)).await;
            let boundary = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                let reached = if slow_identity {
                    !m.requests.lock().await.is_empty()
                } else {
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|method| **method == Method::POST)
                        .count()
                        == 1
                };
                if reached {
                    break;
                }
                assert!(
                    std::time::Instant::now() < boundary,
                    "{action} peer boundary"
                );
                tokio::task::yield_now().await;
            }
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            if slow_identity {
                stop_pump_until(|| operation.is_finished()).await;
                not_sent(
                    operation.await.unwrap(),
                    "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                );
                assert_eq!(
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|method| **method == Method::POST)
                        .count(),
                    0
                );
            } else {
                assert!(!operation.is_finished());
                drop(reply);
                stop_pump_until(|| operation.is_finished()).await;
                assert_eq!(
                    operation.await.unwrap().unwrap().state,
                    if action == "pause" {
                        JobState::Paused
                    } else {
                        JobState::Printing
                    }
                );
                assert_eq!(
                    m.requests
                        .lock()
                        .await
                        .iter()
                        .filter(|method| **method == Method::POST)
                        .count(),
                    1
                );
            }
            drop(identity);
            server.abort();
            clock.abort();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn moonraker_and_u1_pause_resume_transport_deadlines() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    for kind in ["moonraker", "snapmaker-u1"] {
        for action in ["pause", "resume"] {
            for slow_identity in [true, false] {
                let clock = stop_clock_driver();
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let config = crate::config::Printer {
                    id: "test".into(),
                    kind: Some(kind.into()),
                    url: Some(format!("http://{}", listener.local_addr().unwrap())),
                    ..Default::default()
                };
                let client = crate::moonraker::Client::new(config).unwrap();
                let entered = Arc::new(tokio::sync::Notify::new());
                let release = Arc::new(tokio::sync::Notify::new());
                let commands = Arc::new(AtomicUsize::new(0));
                let changed = Arc::new(AtomicBool::new(false));
                let m = Arc::new(StopMoon {
                    phase: Mutex::new(0),
                    scenario: "confirmed",
                    commands: Mutex::new(0),
                });
                let app = Router::new()
                    .fallback(any({
                        let entered = entered.clone();
                        let release = release.clone();
                        let commands = commands.clone();
                        let changed = changed.clone();
                        move |state: State<Arc<StopMoon>>, request: axum::extract::Request| {
                            let entered = entered.clone();
                            let release = release.clone();
                            let commands = commands.clone();
                            let changed = changed.clone();
                            async move {
                                let path = request.uri().path().to_owned();
                                if path == format!("/printer/print/{action}") {
                                    let _ = axum::body::to_bytes(request.into_body(), 4096)
                                        .await
                                        .unwrap();
                                    commands.fetch_add(1, Ordering::SeqCst);
                                    entered.notify_one();
                                    release.notified().await;
                                    changed.store(true, Ordering::SeqCst);
                                    return Json(json!({"result":"ok"}));
                                }
                                if slow_identity {
                                    entered.notify_one();
                                    release.notified().await;
                                }
                                let Json(mut value) = stop_moon_reply(state, request).await;
                                if path == "/printer/objects/query" {
                                    let paused =
                                        (action == "resume") != changed.load(Ordering::SeqCst);
                                    value["result"]["status"]["print_stats"]["state"] =
                                        json!(if paused { "paused" } else { "printing" });
                                    value["result"]["status"]["virtual_sdcard"]["is_active"] =
                                        json!(!paused);
                                }
                                Json(value)
                            }
                        }
                    }))
                    .with_state(m);
                let server = tokio::spawn(async move {
                    axum::serve(listener, app).await.unwrap();
                });
                let operation = tokio::spawn(async move {
                    crate::stop_deadline::control(async {
                        tokio::time::sleep(std::time::Duration::from_millis(3999)).await;
                        client.snapshot().await?;
                        client.command(&format!("/printer/print/{action}")).await?;
                        client.snapshot().await
                    })
                    .await
                });
                for _ in 0..100 {
                    tokio::task::yield_now().await;
                }
                tokio::time::advance(std::time::Duration::from_millis(3999)).await;
                entered.notified().await;
                tokio::time::advance(std::time::Duration::from_secs(1)).await;
                if slow_identity {
                    stop_pump_until(|| operation.is_finished()).await;
                    not_sent(
                        operation.await.unwrap(),
                        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                    );
                    assert_eq!(commands.load(Ordering::SeqCst), 0);
                } else {
                    assert!(!operation.is_finished());
                    release.notify_one();
                    stop_pump_until(|| operation.is_finished()).await;
                    assert_eq!(
                        operation.await.unwrap().unwrap().printer.state,
                        if action == "pause" {
                            PrinterState::Paused
                        } else {
                            PrinterState::Printing
                        }
                    );
                    assert_eq!(commands.load(Ordering::SeqCst), 1);
                }
                server.abort();
                clock.abort();
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn pause_resume_held_machine_lock_never_reaches_http_peer() {
    for action in ["pause", "resume"] {
        let (mut prusa, p, ps) = prusa_mock().await;
        let (mut octo, o, os) = stop_octo_mock().await;
        let (mut duet, d, ds) = duet_dispatch_mock().await;
        for backend in [&mut prusa, &mut octo, &mut duet] {
            backend.transitions.insert("test".into(), Mutex::new(()));
            let lock = backend.machines["test"].clone();
            let held = lock.lock().await;
            let result = if action == "pause" {
                backend.pause("test").await
            } else {
                backend.resume("test").await
            };
            not_sent(
                result,
                "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
            );
            drop(held);
        }
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(p.requests.lock().await.is_empty());
        assert!(o.requests.lock().await.is_empty());
        assert!(d.requests.lock().await.is_empty());
        ps.abort();
        os.abort();
        ds.abort();
    }
}

// Share the loopback protocol fixture with the integration tests, loaded once.
#[path = "../tests/helpers/ipv6.rs"]
mod ipv6;
#[path = "../tests/helpers/moonraker.rs"]
mod tracked_moon;

#[tokio::test(start_paused = true)]
async fn moonraker_tracked_controls_obey_send_deadline() {
    use std::time::Duration;
    for kind in ["moonraker", "snapmaker-u1"] {
        for action in ["stop", "cancel", "pause", "resume"] {
            for boundary in ["lock", "history", "refused", "sent", "lost", "stalled"] {
                let clock = stop_clock_driver();
                let fake = tracked_moon::Fake::new().await;
                let mut config = fake.config();
                config.printers[0].kind = Some(kind.into());
                let backend = Arc::new(Printers::new(config).unwrap());
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("synthetic.gcode");
                // The Snapmaker U1 refuses G-code that selects no print tool.
                let bytes: &[u8] = if kind == "snapmaker-u1" {
                    b"; nozzle_diameter = 0.4\n; synthetic deadline fixture\nT0\nG28\nG1 X1 Y1\n"
                } else {
                    b"; nozzle_diameter = 0.4\n; synthetic deadline fixture\nG28\nG1 X1 Y1\n"
                };
                std::fs::write(&path, bytes).unwrap();
                let mut prepared = target();
                prepared.path = path;
                prepared.digest = hash(bytes);
                prepared.profiles = backend.profiles("test").unwrap();
                let client = backend.moonraker["test"].clone();
                prepared.info = client
                    .review(&client.snapshot().await.unwrap())
                    .await
                    .unwrap();
                backend.jobs.lock().await.insert("one".into(), prepared);
                backend.clear("test").await.unwrap();
                assert_eq!(
                    backend.start("one").await.unwrap().state,
                    JobState::Printing
                );
                if action == "resume" {
                    assert_eq!(backend.pause("test").await.unwrap().state, JobState::Paused);
                }
                let live = backend.printer("test").await.unwrap();
                // A fresh acknowledgement makes an accidental bed invalidation observable.
                backend.clear("test").await.unwrap();
                let before = backend.tracked("one").await.unwrap();
                let commands_before = fake.commands().await;
                let lock = if matches!(action, "stop" | "cancel") {
                    backend.stop_commands["test"].clone()
                } else {
                    backend.machines["test"].clone()
                };
                let held = lock.lock().await;
                let command = format!(
                    "/printer/print/{}",
                    if action == "stop" { "cancel" } else { action }
                );
                {
                    let mut machine = fake.shared.machine.lock().await;
                    machine.records.clear();
                    if boundary == "history" {
                        machine.block = Some("/server/history/job".into());
                    } else if matches!(boundary, "sent" | "lost" | "stalled") {
                        machine.hold_reply = Some(command.clone());
                        if boundary == "lost" {
                            machine.lose_control_reply = true;
                        }
                    } else if boundary == "refused" {
                        machine.name = "replacement.gcode".into();
                    }
                }
                let operation = tokio::spawn({
                    let backend = backend.clone();
                    async move {
                        match action {
                            "stop" => backend
                                .stop_live(
                                    "test",
                                    live.job_id.as_deref().unwrap(),
                                    live.job_name.as_deref().unwrap(),
                                    live.job_path.as_deref(),
                                )
                                .await
                                .map(|p| p.state),
                            "cancel" => backend.cancel("one").await.map(|j| {
                                if j.state == JobState::Cancelled {
                                    PrinterState::Idle
                                } else {
                                    PrinterState::Error
                                }
                            }),
                            "pause" => backend.pause("test").await.map(|j| {
                                if j.state == JobState::Paused {
                                    PrinterState::Paused
                                } else {
                                    PrinterState::Error
                                }
                            }),
                            _ => backend.resume("test").await.map(|j| {
                                if j.state == JobState::Printing {
                                    PrinterState::Printing
                                } else {
                                    PrinterState::Error
                                }
                            }),
                        }
                    }
                });
                for _ in 0..100 {
                    tokio::task::yield_now().await;
                }
                if boundary == "sent" {
                    tokio::time::advance(Duration::from_millis(3999)).await;
                }
                if boundary == "lock" {
                    tokio::time::advance(Duration::from_secs(4)).await;
                    stop_pump_until(|| operation.is_finished()).await;
                    assert!(
                        fake.shared.machine.lock().await.records.is_empty(),
                        "{action}"
                    );
                    drop(held);
                } else if boundary == "refused" {
                    drop(held);
                } else {
                    drop(held);
                    fake.shared.entered.notified().await;
                    // Past the send deadline; a "sent" reply still lands inside the
                    // client's own four-second reply timeout.
                    tokio::time::advance(Duration::from_secs(if boundary == "sent" {
                        2
                    } else {
                        4
                    }))
                    .await;
                }
                if matches!(boundary, "lost" | "stalled") {
                    if boundary == "lost" {
                        fake.shared.release.notify_one();
                    } else {
                        // The complete request has reached the peer; expire only its reply.
                        tokio::time::advance(Duration::from_secs(60)).await;
                    }
                    stop_pump_until(|| operation.is_finished()).await;
                    // A lost reply is uncertain unless fresh status confirms the outcome;
                    // either way it is never reported as unsent.
                    let result = operation.await.unwrap();
                    assert!(
                        !matches!(result, Err(Error::NotSent(_))),
                        "{kind} {action}: {result:?}"
                    );
                    fake.shared.release.notify_one();
                    // Reconcile twice: observing a later status must never replay a command.
                    backend.printer("test").await.unwrap();
                    backend.printer("test").await.unwrap();
                    assert_eq!(
                        fake.commands().await,
                        vec![command],
                        "{kind} {action} {boundary}"
                    );
                } else if boundary == "sent" {
                    assert!(!operation.is_finished(), "{action}");
                    fake.shared.release.notify_one();
                    stop_pump_until(|| operation.is_finished()).await;
                    let result = operation.await.unwrap();
                    if let Err(error) = &result {
                        let records = fake.shared.machine.lock().await.records.clone();
                        panic!("{kind} {action}: {error:?} after {records:?}");
                    }
                    assert_eq!(
                        result.unwrap(),
                        match action {
                            "pause" => PrinterState::Paused,
                            "resume" => PrinterState::Printing,
                            _ => PrinterState::Idle,
                        }
                    );
                    assert_eq!(fake.commands().await, vec![command]);
                    assert_eq!(
                        backend.tracked("one").await.unwrap().job.state,
                        match action {
                            "pause" => JobState::Paused,
                            "resume" => JobState::Printing,
                            _ => JobState::Cancelled,
                        }
                    );
                } else {
                    stop_pump_until(|| operation.is_finished()).await;
                    let result = operation.await.unwrap();
                    if boundary == "refused" {
                        assert!(
                            matches!(result, Err(Error::NotSent(_))),
                            "{kind} {action}: {result:?}"
                        );
                    } else {
                        not_sent(
                            result,
                            "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
                        );
                    }
                    fake.shared.release.notify_one();
                    let after = backend.tracked("one").await.unwrap();
                    assert_eq!(after.job.state, before.job.state, "{action} {boundary}");
                    assert_eq!(after.history, before.history, "{action} {boundary}");
                    assert_eq!(after.remote, before.remote);
                    assert_eq!(after.attempted, before.attempted);
                    // Observe the bed again after releasing the history request.
                    // A replaced job ("refused") is itself a reason to check the bed again.
                    if boundary != "refused" {
                        assert_eq!(
                            client.snapshot().await.unwrap().printer.needs_clearing,
                            Some(false),
                            "{kind} {action} {boundary}"
                        );
                    }
                    assert!(fake.commands().await.is_empty(), "{action} {boundary}");
                }
                assert_eq!(
                    commands_before
                        .iter()
                        .filter(|p| p.as_str() == "/printer/print/start")
                        .count(),
                    1
                );
                assert!(!fake
                    .commands()
                    .await
                    .iter()
                    .any(|p| p == "/printer/print/start"));
                clock.abort();
            }
        }
    }
}
#[tokio::test(start_paused = true)]
async fn repetier_cancel_slow_status_preserves_history_and_bed_check() {
    let clock = stop_clock_driver();
    let (backend, mock, server) = mock().await;
    let mut job = target();
    job.attempted = true;
    job.job.state = JobState::Printing;
    job.remote = Some("9".into());
    job.history = json!({"job":9,"unknown":"preserved"});
    let history = job.history.clone();
    backend.jobs.lock().await.insert("one".into(), job.clone());
    let bed = backend.bed_ready("test", Some("READY"));
    let held = mock.live.lock().await;
    let backend = Arc::new(backend);
    let cancel = tokio::spawn({
        let backend = backend.clone();
        async move { backend.cancel("one").await }
    });
    stop_pump_until(|| mock.requests.try_lock().is_ok_and(|r| !r.is_empty())).await;
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    stop_pump_until(|| cancel.is_finished()).await;
    not_sent(
        cancel.await.unwrap(),
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
    );
    drop(held);
    let after = backend.tracked("one").await.unwrap();
    assert_eq!(after.history, history);
    assert_eq!(after.job.state, JobState::Printing);
    assert_eq!(after.remote, job.remote);
    assert!(!after.cancelling);
    assert_eq!(backend.bed_ready("test", Some("READY")), bed);
    assert!(mock
        .requests
        .lock()
        .await
        .iter()
        .all(|a| a == "listPrinter"));
    server.abort();
    clock.abort();
}

#[tokio::test(start_paused = true)]
async fn monitoring_cancel_preserves_history_without_dispatch() {
    for kind in ["snapmaker-2", "snapmaker-j1", "elegoo-sdcp"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut backend = empty();
        let config = crate::config::Printer {
            id: "test".into(),
            kind: Some(kind.into()),
            host: Some("127.0.0.1".into()),
            port: Some(listener.local_addr().unwrap().port()),
            // Snapmaker monitoring takes no profile; Elegoo needs one.
            profile: (kind == "elegoo-sdcp").then(|| "centauri".into()),
            ..Default::default()
        };
        if kind == "elegoo-sdcp" {
            backend.sdcp.insert(
                "test".into(),
                Arc::new(crate::elegoo_sdcp::Client::new(config.clone()).unwrap()),
            );
        } else {
            backend.snapmaker.insert(
                "test".into(),
                Arc::new(crate::snapmaker::Client::new(config.clone()).unwrap()),
            );
        }
        backend.configs.push(config);
        let mut job = target();
        job.attempted = true;
        job.job.state = JobState::Printing;
        job.history = json!({"unknown":"preserved"});
        backend.jobs.lock().await.insert("one".into(), job.clone());
        let bed = backend.bed_ready("test", Some("READY"));
        let lock = Arc::new(Mutex::new(()));
        backend.stop_commands.insert("test".into(), lock.clone());
        let held = lock.lock().await;
        assert!(
            matches!(backend.cancel("one").await, Err(Error::NotSent(_))),
            "{kind}"
        );
        drop(held);
        let after = backend.tracked("one").await.unwrap();
        assert_eq!(after.history, job.history, "{kind}");
        assert_eq!(after.job.state, job.job.state, "{kind}");
        assert!(!after.cancelling, "{kind}");
        assert_eq!(backend.bed_ready("test", Some("READY")), bed, "{kind}");
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), listener.accept())
                .await
                .is_err(),
            "{kind}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn repetier_external_stop_is_not_sent_without_status_or_command() {
    let (backend, mock, server) = mock().await;
    let bed = backend.bed_ready("test", Some("READY"));
    not_sent(
        backend.stop_live("test", "9", "external.gcode", None).await,
        crate::repetier::STOP,
    );
    assert!(mock.requests.lock().await.is_empty());
    assert!(backend.jobs.lock().await.is_empty());
    assert_eq!(backend.bed_ready("test", Some("READY")), bed);
    server.abort();
}
