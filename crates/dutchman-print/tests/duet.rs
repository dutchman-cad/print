//! Duet control policy exercised only against test-owned loopback servers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::unreachable)]
#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/duet.rs"]
mod fake;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/slicer.rs"]
mod slicer_fixture;
#[path = "helpers/stalled_reply.rs"]
mod stalled_reply;
#[path = "helpers/synthetic_server.rs"]
mod synthetic_server;

use axum::{body::Body, http::StatusCode, Router};
use dutchman_print::{
    backend::{Backend, Error, JobState, Options, PrinterState},
    duet::Client,
    printers::Printers,
    safety::Safety,
};
use fake::Fake;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

fn input(dir: &Path) -> PathBuf {
    slicer_fixture::input(dir, |input| {
        vec![
            "--export-gcode".into(),
            "--no-binary-gcode".into(),
            format!(
                "--output={}",
                input.parent().unwrap().join("sliced.gcode").display()
            ),
            "--printer-profile=Machine".into(),
            "--print-profile=Draft".into(),
            "--material-profile=PLA".into(),
            input.display().to_string(),
        ]
    })
}
async fn backend(f: &Fake, dir: &Path) -> Arc<Safety> {
    let path = input(dir);
    let b = Arc::new(Safety::new(Arc::new(Printers::new(f.config()).unwrap())));
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    b
}
fn staged() -> String {
    format!(
        "0:/gcodes/dutchman-{}.gcode",
        dutchman_print::safety::hash(b"one")
    )
}
fn start_command() -> String {
    format!("M32 \"{}\"", staged())
}
async fn deletes(f: &Fake) -> usize {
    f.shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .filter(|(path, _)| path == "/rr_delete")
        .count()
}

#[tokio::test]
async fn session_password_errors_and_reconnect_after_401() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    assert_eq!(
        c.snapshot().await.unwrap().printer.state,
        PrinterState::Idle
    );
    c.snapshot().await.unwrap();
    // The reported session timeout is honoured: one login serves later reads.
    assert_eq!(f.shared.machine.lock().await.connects, 1);
    // A dropped session returns 401; reads log in again and continue.
    f.shared.machine.lock().await.keys.clear();
    c.snapshot().await.unwrap();
    assert_eq!(f.shared.machine.lock().await.connects, 2);
    // A short idle timeout causes a new login before the next request.
    f.shared.machine.lock().await.session_timeout = 1;
    f.shared.machine.lock().await.keys.clear();
    c.snapshot().await.unwrap();
    let before = f.shared.machine.lock().await.connects;
    let begin = std::time::Instant::now();
    while begin.elapsed() < Duration::from_millis(5) {
        tokio::task::yield_now().await;
    }
    c.model("state").await.unwrap();
    assert_eq!(f.shared.machine.lock().await.connects, before + 1);

    f.shared.machine.lock().await.password = Some("other".into());
    f.shared.machine.lock().await.keys.clear();
    assert!(matches!(c.snapshot().await, Err(Error::Authentication)));
    let public =
        serde_json::to_string(&Printers::new(f.config()).unwrap().printers().await.unwrap())
            .unwrap();
    assert!(!public.contains("secret") && !public.contains(&f.url));
    assert!(public.contains("Authentication failed. Check the Duet password."));

    f.shared.machine.lock().await.sessions_full = true;
    let error = c.snapshot().await.err().unwrap().to_string();
    assert!(error.contains("no free sessions"), "{error}");
    let public =
        serde_json::to_string(&Printers::new(f.config()).unwrap().printers().await.unwrap())
            .unwrap();
    assert!(public.contains("no free sessions") && public.contains("offline"));
}

#[tokio::test]
async fn object_model_states_progress_and_temperatures() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    for (status, expected) in [
        ("idle", PrinterState::Idle),
        ("processing", PrinterState::Printing),
        ("pausing", PrinterState::Printing),
        ("resuming", PrinterState::Printing),
        ("cancelling", PrinterState::Printing),
        ("changingTool", PrinterState::Printing),
        ("paused", PrinterState::Paused),
        ("busy", PrinterState::Busy),
        ("starting", PrinterState::Busy),
        ("updating", PrinterState::Busy),
        ("simulating", PrinterState::Busy),
        ("halted", PrinterState::Error),
        ("off", PrinterState::Offline),
        ("disconnected", PrinterState::Offline),
        ("future", PrinterState::Error),
    ] {
        f.shared.machine.lock().await.status = status.into();
        let live = c.snapshot().await.unwrap();
        assert_eq!(live.printer.state, expected, "{status}");
        if status == "future" {
            assert_eq!(
                live.printer.detail.as_deref(),
                Some("Unknown Duet state. Read fresh status.")
            );
            assert!(dutchman_print::duet::ready(&live).is_err());
        } else {
            assert_eq!(live.printer.detail.as_deref(), Some(status));
            assert_eq!(dutchman_print::duet::ready(&live).is_ok(), status == "idle");
        }
    }
    f.external("processing").await;
    let p = c.snapshot().await.unwrap().printer;
    assert_eq!(p.job_id.as_deref(), Some("0:/gcodes/external.gcode"));
    assert_eq!(p.job_name.as_deref(), Some("external.gcode"));
    assert_eq!(p.progress, Some(0.25));
    assert_eq!(p.seconds_left, Some(321));
    assert_eq!(p.nozzle_temperature, Some(201.5));
    assert_eq!(p.bed_temperature, Some(59.0));
    {
        let mut m = f.shared.machine.lock().await;
        m.current_tool = -1;
        m.times_left = Value::Null;
    }
    let p = c.snapshot().await.unwrap().printer;
    assert_eq!(p.nozzle_temperature, None);
    assert_eq!(p.seconds_left, None);
    // Tools are found by number and use their own heaters, never an array position.
    {
        let mut m = f.shared.machine.lock().await;
        m.current_tool = 1;
        m.tools = json!([{"number":0,"heaters":[2],"extruders":[1]},{"number":1,"heaters":[1],"extruders":[0]}]);
        m.heat["heaters"]
            .as_array_mut()
            .unwrap()
            .push(json!({"current":150.0}));
    }
    assert_eq!(
        c.snapshot().await.unwrap().printer.nozzle_temperature,
        Some(201.5)
    );
    f.shared.machine.lock().await.current_tool = 0;
    assert_eq!(
        c.snapshot().await.unwrap().printer.nozzle_temperature,
        Some(150.0)
    );
}

#[tokio::test]
async fn stage_start_control_finish_cleanup_and_clearance() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("Bed clearance"));
    b.clear("test").await.unwrap();
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert!(b.pause("test").await.is_err());
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    assert_eq!(
        f.commands().await,
        vec![start_command(), "M25".into(), "M24".into()]
    );
    {
        let m = f.shared.machine.lock().await;
        let upload = m
            .records
            .iter()
            .position(|(p, _)| p == "/rr_upload")
            .unwrap();
        let start = m
            .records
            .iter()
            .position(|(p, q)| p == "/rr_gcode" && q.contains("M32"))
            .unwrap();
        assert!(m.records[..upload]
            .iter()
            .any(|(p, q)| p == "/rr_model" && q.contains("key=state")));
        assert!(m.records[upload + 1..start]
            .iter()
            .any(|(p, _)| p == "/rr_filelist"));
        assert!(m
            .files
            .contains_key(staged().strip_prefix("0:/gcodes/").unwrap()));
    }
    // Standalone firmware does not report how a file ended.
    {
        let mut m = f.shared.machine.lock().await;
        m.status = "idle".into();
        m.last_file = m.file.take();
    }
    assert_eq!(b.job("one").await.unwrap().state, JobState::Ended);
    // A status read never deletes printer files; forgetting the finished job does.
    assert!(!f.shared.machine.lock().await.files.is_empty());
    assert_eq!(deletes(&f).await, 0);
    assert_eq!(b.job("one").await.unwrap().state, JobState::Ended);
    assert_eq!(deletes(&f).await, 0);
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
    b.clear("test").await.unwrap();
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(false));
    b.forget("one").await.unwrap();
    assert!(f.shared.machine.lock().await.files.is_empty());
    assert_eq!(deletes(&f).await, 1);
}

#[tokio::test]
async fn cancel_pauses_first_then_stops_once_and_cleans_up() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![start_command(), "M25".into(), "M0".into()]
    );
    assert!(f.shared.machine.lock().await.files.is_empty());
    assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
}

#[tokio::test]
async fn unsafe_start_cases_send_no_start() {
    // Independent fixtures overlap reconciliation waits, with at most four slicers.
    let mut cases = tokio::task::JoinSet::new();
    for mode in [
        "busy",
        "starting",
        "simulating",
        "updating",
        "halted",
        "off",
        "unknown",
        "input",
        "output",
        "firmware",
        "tools",
        "existing",
    ] {
        if cases.len() == 4 {
            cases.join_next().await.unwrap().unwrap();
        }
        cases.spawn(async move {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            match mode {
                "busy" | "starting" | "simulating" | "updating" | "halted" | "off" => {
                    m.status = mode.into()
                }
                "unknown" => m.status = "future".into(),
                "input" => std::fs::write(dir.path().join("input.3mf"), b"changed").unwrap(),
                "output" => std::fs::write(dir.path().join("sliced.gcode"), b"G28\n").unwrap(),
                "firmware" => m.firmware = "3.6.0".into(),
                "tools" => {
                    m.tools = json!([{"number":0,"heaters":[1],"extruders":[0]},{"number":1,"heaters":[1],"extruders":[1]}])
                }
                "existing" => {
                    let name = staged().strip_prefix("0:/gcodes/").unwrap().to_owned();
                    m.files.insert(name, b"other".to_vec());
                }
                _ => unreachable!(),
            }
        }
        assert!(b.start("one").await.is_err(), "{mode}");
        assert!(f.commands().await.is_empty(), "{mode}");
        let m = f.shared.machine.lock().await;
        assert!(!m.records.iter().any(|(p, _)| p == "/rr_upload"), "{mode}");
        if mode == "existing" {
            assert_eq!(m.files.values().next().unwrap(), b"other");
        }
        });
    }
    while let Some(case) = cases.join_next().await {
        case.unwrap();
    }
}

#[tokio::test]
async fn failed_and_uncertain_uploads_are_deleted_without_start() {
    for mode in ["err", "lost", "size"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            // Several unrelated files make the listing span pages.
            for name in ["a.gcode", "b.gcode", "z.gcode"] {
                m.files.insert(name.into(), b"G1".to_vec());
            }
            match mode {
                "err" => m.upload_err = true,
                "lost" => m.upload_lost = true,
                _ => m.bad_size = true,
            }
        }
        assert!(b.start("one").await.is_err(), "{mode}");
        assert!(f.commands().await.is_empty(), "{mode}");
        assert_eq!(deletes(&f).await, 1, "{mode}");
        let m = f.shared.machine.lock().await;
        assert_eq!(m.files.len(), 3, "{mode}");
        assert!(
            !m.files.keys().any(|n| n.starts_with("dutchman-")),
            "{mode}"
        );
        drop(m);
        assert_eq!(b.job("one").await.unwrap().state, JobState::Ready);
    }
}

#[tokio::test]
async fn lost_start_reply_is_reconciled_and_never_resent() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string()
        .contains("The reply to Start was lost."));
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(f.commands().await, vec![start_command()]);
}

#[tokio::test]
async fn expired_session_during_a_command_is_not_resent() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    f.shared.machine.lock().await.expire_on_gcode = true;
    let error = b.pause("test").await.unwrap_err().to_string();
    assert!(error.contains("session expired"), "{error}");
    assert_eq!(f.commands().await, vec![start_command()]);
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    assert_eq!(f.commands().await, vec![start_command(), "M25".into()]);
}

#[tokio::test]
async fn delayed_transitions_are_polled_and_each_command_sent_once() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.delay_reads = 5;
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.pause("test").await.unwrap().state, JobState::Paused);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.resume("test").await.unwrap().state, JobState::Printing);
    f.shared.machine.lock().await.delay_reads = 4;
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![
            start_command(),
            "M25".into(),
            "M24".into(),
            "M25".into(),
            "M0".into()
        ]
    );
}

#[tokio::test]
async fn controls_require_the_tracked_live_file() {
    let f = Fake::new().await;
    let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    f.external("processing").await;
    assert!(b.pause("test").await.is_err());
    f.shared.machine.lock().await.status = "paused".into();
    assert!(b.resume("test").await.is_err());
    assert!(f.commands().await.is_empty());

    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.file = Some("0:/gcodes/external.gcode".into());
    }
    assert!(b.pause("test").await.is_err());
    assert!(b
        .review_action("cancel", "test", Some("one"))
        .await
        .is_err());
    assert_eq!(f.commands().await, vec![start_command()]);
}

#[tokio::test]
async fn printer_stop_external_job_pauses_then_stops_and_leaves_its_file() {
    for paused in [false, true] {
        let f = Fake::new().await;
        let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
        f.external(if paused { "paused" } else { "processing" })
            .await;
        let live = b.printer("test").await.unwrap();
        assert!(b
            .stop("test", "0:/gcodes/other.gcode", "other.gcode", None)
            .await
            .is_err());
        assert!(f.commands().await.is_empty());
        let p = b
            .stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            )
            .await
            .unwrap();
        assert_eq!(p.state, PrinterState::Idle);
        assert_eq!(p.needs_clearing, Some(true));
        assert_eq!(
            f.commands().await,
            if paused {
                vec!["M0".to_string()]
            } else {
                vec!["M25".into(), "M0".into()]
            }
        );
        assert!(f
            .shared
            .machine
            .lock()
            .await
            .files
            .contains_key("external.gcode"));
        assert_eq!(deletes(&f).await, 0);
    }
}

const PAUSE_SENT: &str = "A pause was sent to the printer, but the command that ends the print was not. The printer may still be running, may already be paused, or may pause later, for example when heating ends. Read fresh status and confirm again, or use the printer's own controls.";

async fn stop_current(
    b: &Safety,
) -> Result<dutchman_print::backend::Printer, dutchman_print::backend::Error> {
    let live = b.printer("test").await.unwrap();
    b.stop(
        "test",
        live.job_id.as_deref().unwrap(),
        live.job_name.as_deref().unwrap(),
        live.job_path.as_deref(),
    )
    .await
}

#[tokio::test]
async fn stop_goes_out_during_a_tool_change_or_resume() {
    for status in ["changingTool", "resuming"] {
        let f = Fake::new().await;
        let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
        f.external(status).await;
        let stopped = stop_current(&b).await.unwrap();
        assert_eq!(stopped.state, PrinterState::Idle, "{status}");
        assert_eq!(f.commands().await, vec!["M25", "M0"], "{status}");
    }
}

#[tokio::test]
async fn cancel_of_the_tracked_job_goes_out_during_a_tool_change_or_resume() {
    for status in ["changingTool", "resuming"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        f.shared.machine.lock().await.status = status.into();
        stop_current(&b).await.unwrap();
        assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
        assert_eq!(
            f.commands().await,
            vec![start_command(), "M25".into(), "M0".into()],
            "{status}"
        );
    }
}

#[tokio::test]
async fn stop_names_what_the_printer_is_doing_instead_of_a_print() {
    for (status, said) in [
        ("cancelling", "already cancelling"),
        ("simulating", "simulating this file"),
        ("starting", "starting up"),
        ("updating", "updating its firmware"),
    ] {
        let f = Fake::new().await;
        let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
        f.external(status).await;
        let error = stop_current(&b).await.unwrap_err();
        assert!(
            matches!(error, Error::NotSent(ref m) if m.contains(said) && m.contains("Nothing was sent")),
            "{status}: {error}"
        );
        assert!(f.commands().await.is_empty(), "{status}");
    }
}

#[tokio::test]
async fn a_second_confirmed_stop_works_once_a_late_pause_takes_effect() {
    let f = Fake::new().await;
    let b = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    f.external("processing").await;
    f.shared.machine.lock().await.hold_controls = true;
    let error = stop_current(&b).await.unwrap_err();
    assert!(
        matches!(error, Error::Refused(ref m) if m == PAUSE_SENT),
        "{error}"
    );
    // Still pausing: no second pause, and M0 waits for "paused".
    let error = stop_current(&b).await.unwrap_err();
    assert!(matches!(error, Error::NotSent(_)), "{error}");
    assert_eq!(f.commands().await, vec!["M25"]);
    f.shared.machine.lock().await.status = "paused".into();
    assert_eq!(stop_current(&b).await.unwrap().state, PrinterState::Idle);
    assert_eq!(f.commands().await, vec!["M25", "M0"]);
}

#[tokio::test]
async fn stop_overtakes_a_pending_pause_of_the_tracked_job() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    f.shared.machine.lock().await.hold_controls = true;
    let pause = tokio::spawn({
        let b = b.clone();
        async move { b.pause("test").await }
    });
    timeout(Duration::from_secs(30), f.shared.polled.notified())
        .await
        .unwrap();
    assert!(!pause.is_finished());
    let live = b.printer("test").await.unwrap();
    assert_eq!(live.detail.as_deref(), Some("pausing"));
    let stop = tokio::spawn({
        let b = b.clone();
        async move {
            b.stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            )
            .await
        }
    });
    timeout(Duration::from_secs(30), f.shared.polled.notified())
        .await
        .unwrap();
    f.shared.machine.lock().await.status = "paused".into();
    assert_eq!(
        timeout(Duration::from_secs(30), stop)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .state,
        PrinterState::Idle
    );
    let paused = timeout(Duration::from_secs(30), pause)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        paused.state,
        JobState::Paused | JobState::Cancelled
    ));
    assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
    assert_eq!(
        f.commands().await,
        vec![start_command(), "M25".into(), "M0".into()]
    );
    assert!(f.shared.machine.lock().await.files.is_empty());
}

#[tokio::test]
async fn halted_printer_fails_the_tracked_job() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    b.start("one").await.unwrap();
    f.shared.machine.lock().await.status = "halted".into();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Failed);
    // The staged file stays until the printer is idle again.
    assert_eq!(deletes(&f).await, 0);
    {
        let mut m = f.shared.machine.lock().await;
        m.status = "idle".into();
        m.last_file = m.file.take();
    }
    assert_eq!(b.job("one").await.unwrap().state, JobState::Failed);
    // A status read never deletes printer files; forgetting the finished job does.
    assert_eq!(deletes(&f).await, 0);
    assert!(!f.shared.machine.lock().await.files.is_empty());
    b.forget("one").await.unwrap();
    assert!(f.shared.machine.lock().await.files.is_empty());
}

#[tokio::test]
async fn configured_nozzle_must_match_slicer_and_be_set() {
    for nozzle in [Some(0.6), None] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let path = input(dir.path());
        let mut config = f.config();
        config.printers[0].nozzle_diameter = nozzle;
        let b = Printers::new(config).unwrap();
        let error = b
            .prepare("one", &path, "test", Options::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("nozzle"), "{error}");
        if nozzle.is_some() {
            assert!(error.contains("0.6") && error.contains("0.4"), "{error}");
        } else {
            assert!(error.contains("nozzle_diameter"), "{error}");
        }
        assert!(f.commands().await.is_empty());
    }
}

#[tokio::test]
async fn restart_preserves_uncertain_attempt_and_requires_new_bed_clearance() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let input = input(dir.path());
    let state = dir.path().join("jobs.json");
    let safety = dir.path().join("safety.json");
    let raw = Arc::new(Printers::new(f.config()).unwrap().with_store(state.clone()));
    let b = Safety::new(raw).with_store(safety.clone());
    b.prepare("one", &input, "test", Options::default())
        .await
        .unwrap();
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert!(b.start("one").await.is_err());
    let raw = Arc::new(Printers::new(f.config()).unwrap());
    raw.restore(&state).await.unwrap();
    let b = Safety::new(raw);
    b.restore(&safety).await.unwrap();
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(f.commands().await.len(), 1);
    for file in [&state, &safety] {
        let value = std::fs::read_to_string(file).unwrap();
        assert!(!value.contains("secret") && !value.contains(&f.url));
    }
    assert_eq!(b.printers().await.unwrap()[0].needs_clearing, Some(true));
}

#[test]
fn config_validates_urls_password_and_nozzle_without_echoing_secrets() {
    let mut p = dutchman_print::config::Printer {
        kind: Some("duet".into()),
        ..Default::default()
    };
    for url in ["http://127.0.0.1", "https://127.0.0.1/gateway/path/"] {
        p.url = Some(url.into());
        assert!(dutchman_print::duet::validate(&p).is_ok());
    }
    for url in [
        "file:///secret",
        "http://maker:secret@127.0.0.1",
        "http://127.0.0.1/?secret",
        "https://127.0.0.1/../secret",
        "http://127.0.0.1:0",
    ] {
        p.url = Some(url.into());
        assert!(!dutchman_print::duet::validate(&p)
            .unwrap_err()
            .contains("secret"));
    }
    p.url = Some("http://127.0.0.1".into());
    for password in ["bad\nsecret", ""] {
        p.password = Some(password.into());
        assert!(!dutchman_print::duet::validate(&p)
            .unwrap_err()
            .contains("secret"));
    }
    p.password = Some("p&ss w=rd".into());
    for nozzle in [0.0, -0.4, f64::NAN, 11.0] {
        p.nozzle_diameter = Some(nozzle);
        assert!(dutchman_print::duet::validate(&p).is_err());
    }
    p.nozzle_diameter = Some(0.4);
    assert!(dutchman_print::duet::validate(&p).is_ok());
    p.api_key = Some("secret".into());
    assert!(dutchman_print::duet::validate(&p).is_err());

    let text = "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='moonraker'\nid='test'\nname='Test'\nmodel='Test'\nurl='http://127.0.0.1'\nnozzle_diameter=0.4\nprinter_profile='M'\nprint_profile='D'\nfilament_profile='P'";
    let config: dutchman_print::config::Config = toml::from_str(text).unwrap();
    assert!(Printers::new(config)
        .err()
        .unwrap()
        .contains("only for Duet"));
}

#[tokio::test]
async fn special_characters_in_the_password_are_encoded() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.password = Some("p&ss w=rd%#".into());
    let mut config = f.config().printers.remove(0);
    config.password = Some("p&ss w=rd%#".into());
    let c = Client::new(config).unwrap();
    assert_eq!(
        c.snapshot().await.unwrap().printer.state,
        PrinterState::Idle
    );
}

#[tokio::test]
async fn api_actions_require_fresh_confirmation_before_commands() {
    use axum::http::Request;
    use tower::ServiceExt as _;
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(Printers::new(f.config()).unwrap());
    let safety = Safety::new(raw.clone());
    safety
        .prepare("one", &input(dir.path()), "test", Options::default())
        .await
        .unwrap();
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.path().join("api");
    settings.storage.min_free = 0;
    std::fs::create_dir_all(&settings.storage.data_dir).unwrap();
    safety
        .save(&settings.storage.data_dir.join("safety.json"))
        .await
        .unwrap();
    let app = dutchman_print::router(raw, settings);
    for path in [
        "/api/v1/jobs/one/start",
        "/api/v1/jobs/one/cancel",
        "/api/v1/printers/test/pause",
        "/api/v1/printers/test/resume",
        "/api/v1/printers/test/clear",
        "/api/v1/printers/test/stop",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    api_action(&app, "clear", None, 1).await;
    f.shared.machine.lock().await.firmware = "3.6.0".into();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    r#"{"action":"start","printer":"test","job":"one"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(f.commands().await.is_empty());
    f.shared.machine.lock().await.firmware = "3.5.0".into();
    api_action(&app, "start", Some("one"), 2).await;
    api_action(&app, "pause", None, 3).await;
    api_action(&app, "resume", None, 4).await;
    api_action(&app, "stop", None, 5).await;
    assert_eq!(
        f.commands().await,
        vec![
            start_command(),
            "M25".into(),
            "M24".into(),
            "M25".into(),
            "M0".into()
        ]
    );
    assert!(f.shared.machine.lock().await.files.is_empty());
}

async fn api_action(app: &Router, action: &str, job: Option<&str>, token: u64) {
    use tower::ServiceExt as _;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/confirmations")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"action":action,"printer":"test","job":job}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        code,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let challenge: Value = serde_json::from_slice(&bytes).unwrap();
    let route = match job {
        Some(job) => format!("/api/v1/jobs/{job}/{action}"),
        None => format!("/api/v1/printers/test/{action}"),
    };
    let request = || {
        axum::http::Request::builder()
            .method("POST")
            .uri(&route)
            .header("Content-Type", "application/json")
            .header("Plugin-Confirmation", format!("{token:064x}"))
            .body(Body::from(
                json!({"confirmation":challenge["id"]}).to_string(),
            ))
            .unwrap()
    };
    let response = app.clone().oneshot(request()).await.unwrap();
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        code,
        if action == "clear" {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::OK
        },
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn api_reports_configured_controls() {
    let f = Fake::new().await;
    let (_dir, app) = controls::app(f.config());
    controls::listed(&app, controls::ALL).await;
}

#[tokio::test]
async fn shutdown_releases_existing_key_once_without_machine_actions() {
    let f = Fake::new().await;
    let backend = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    backend.printers().await.unwrap();
    backend.shutdown().await.unwrap();
    backend.shutdown().await.unwrap();
    let machine = f.shared.machine.lock().await;
    assert_eq!(
        machine
            .records
            .iter()
            .filter(|(path, _)| path == "/rr_disconnect")
            .count(),
        1
    );
    assert!(machine.keys.is_empty());
    assert!(machine.commands.is_empty());
    assert_eq!(machine.connects, 1);
}

#[tokio::test]
async fn shutdown_deadline_covers_a_printer_that_never_replies() {
    let f = Fake::new().await;
    let backend = Printers::new(f.config()).unwrap();
    backend.printers().await.unwrap();
    f.shared.machine.lock().await.block = Some("/rr_disconnect".into());
    let started = std::time::Instant::now();
    let _ = backend.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(f.commands().await.is_empty());
}

#[tokio::test]
async fn shutdown_of_unreachable_printer_finishes_within_deadline() {
    let f = Fake::new().await;
    let backend = Printers::new(f.config()).unwrap();
    backend.printers().await.unwrap();
    drop(f);
    let started = std::time::Instant::now();
    let _ = backend.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn shutdown_does_not_wait_for_an_outstanding_status_poll() {
    let f = Fake::new().await;
    let backend = Arc::new(Printers::new(f.config()).unwrap());
    backend.printers().await.unwrap();
    f.shared.machine.lock().await.block = Some("/rr_model".into());
    let pending = tokio::spawn({
        let backend = backend.clone();
        async move { backend.printers().await }
    });
    timeout(Duration::from_secs(30), f.shared.entered.notified())
        .await
        .unwrap();
    timeout(Duration::from_secs(30), backend.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        f.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|(path, _)| path == "/rr_disconnect")
            .count(),
        1
    );
    assert!(f.commands().await.is_empty());
    f.shared.release.notify_one();
    pending.await.unwrap().unwrap();
}

#[tokio::test]
async fn cli_saves_state_and_keeps_lock_until_disconnect_finishes() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nkind='duet'\nid='test'\nname='Test'\nmodel='Synthetic'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nurl='{}'\npassword='secret'\nnozzle_diameter=0.4\n", f.url
    )).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let data = dir.path().join("data");
    f.shared.machine.lock().await.block = Some("/rr_disconnect".into());
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(&data)
        .args(["clear", "test", "--yes"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let first = command.spawn().unwrap();
    timeout(Duration::from_secs(30), f.shared.entered.notified())
        .await
        .unwrap();
    let files: Vec<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    for ending in ["printers.json", "printers.safety.json"] {
        let path = files
            .iter()
            .find(|path| path.to_string_lossy().ends_with(ending))
            .unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(saved.is_object());
    }
    let second = timeout(Duration::from_secs(30), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("Another CLI command"));
    assert!(f.commands().await.is_empty());
    f.shared.release.notify_one();
    let first = first.wait_with_output().await.unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(f.commands().await.is_empty());
    // Stop still goes out when another command holds the lock, or the saved state is damaged.
    let saved = files
        .iter()
        .find(|path| path.to_string_lossy().ends_with("printers.json"))
        .unwrap();
    let lock = saved.with_extension("lock");
    for held in [true, false] {
        if held {
            std::fs::create_dir(&lock).unwrap();
        } else {
            std::fs::remove_dir(&lock).unwrap();
            std::fs::write(saved, b"{damaged").unwrap();
        }
        f.external("processing").await;
        f.shared.machine.lock().await.commands.clear();
        let stop = timeout(
            Duration::from_secs(60),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&config)
                .arg("--data-dir")
                .arg(&data)
                .args(["stop", "test", "--yes"])
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            stop.status.success(),
            "{}",
            String::from_utf8_lossy(&stop.stderr)
        );
        assert!(f.commands().await.iter().any(|command| command == "M0"));
    }
    // The damaged file is kept for the owner to restore.
    assert_eq!(std::fs::read(saved).unwrap(), b"{damaged");
}

#[tokio::test]
async fn checklist_sends_no_control_or_upload() {
    let f = Fake::new().await;
    let backend = Printers::one_shot(f.config()).unwrap();
    let report = dutchman_print::check::read(&backend, "test", None)
        .await
        .unwrap();
    assert_eq!(report.reads.len(), 2);
    assert!(f.commands().await.is_empty());
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .records
        .iter()
        .all(|(path, _)| ["/rr_connect", "/rr_model"].contains(&path.as_str())));
    backend.shutdown().await.unwrap();
}

#[tokio::test]
async fn malformed_session_replies_never_send_a_model_request() {
    let f = Fake::new().await;
    for reply in [
        json!({}),
        json!({"err":9}),
        json!({"err":0,"sessionKey":""}),
        json!({"err":0,"sessionKey":"private\nvalue"}),
        json!({"err":0,"sessionKey":"x".repeat(65)}),
        json!({"err":0,"sessionKey":[]}),
    ] {
        f.shared
            .machine
            .lock()
            .await
            .replies
            .insert("/rr_connect".into(), reply.clone());
        let c = Client::new(f.config().printers.remove(0)).unwrap();
        assert!(
            matches!(c.model("state").await, Err(Error::Unavailable)),
            "{reply}"
        );
        assert!(f.shared.machine.lock().await.records.is_empty());
    }
}

#[tokio::test]
async fn malformed_models_and_file_list_pagination_are_unavailable() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    for reply in [json!({"key":"other","result":{}}), json!({"key":"state"})] {
        f.shared
            .machine
            .lock()
            .await
            .replies
            .insert("/rr_model".into(), reply);
        assert!(matches!(c.model("state").await, Err(Error::Unavailable)));
    }
    for reply in [
        json!({"err":1}),
        json!({"err":0,"files":null}),
        json!({"err":0,"files":[],"next":null}),
        json!({"err":0,"files":[],"next":1}),
        json!({"err":0,"files":[{"name":"part.gcode","type":"f"}],"next":0}),
    ] {
        f.shared
            .machine
            .lock()
            .await
            .replies
            .insert("/rr_filelist".into(), reply);
        assert!(matches!(
            c.stored("part.gcode").await,
            Err(Error::Unavailable)
        ));
    }
    let before = f.shared.machine.lock().await.records.len();
    for name in ["", "../part", "a/b", &"x".repeat(101)] {
        assert!(matches!(c.stored(name).await, Err(Error::Unavailable)));
        assert!(matches!(c.delete(name).await, Err(Error::Unavailable)));
        assert!(matches!(
            c.upload(name, b"test").await,
            Err(Error::Unavailable)
        ));
    }
    assert_eq!(f.shared.machine.lock().await.records.len(), before);
    c.shutdown().await.unwrap();
    let before = f.shared.machine.lock().await.connects;
    assert!(matches!(c.model("state").await, Err(Error::Unavailable)));
    assert_eq!(f.shared.machine.lock().await.connects, before);
}

#[tokio::test]
async fn pending_control_refuses_changed_or_ended_live_jobs() {
    for (status, file, expected) in [
        ("idle", None, "The job ended while the command was pending. Read fresh status."),
        ("halted", None, "The job ended while the command was pending. Read fresh status."),
        ("processing", Some("0:/gcodes/other.gcode"), "Live job changed while the command was pending. Read fresh status."),
        ("busy", None, "Duet command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command."),
    ] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        b.start("one").await.unwrap();
        f.shared.machine.lock().await.command_state =
            Some((status.into(), file.map(str::to_owned)));
        let error = b.pause("test").await.unwrap_err();
        assert!(matches!(error, Error::Refused(ref message) if message == expected), "{error}");
        assert_eq!(f.commands().await, vec![start_command(), "M25".into()]);
    }
}

#[tokio::test]
async fn failed_remote_cleanup_requires_manual_inspection() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        m.upload_err = true;
        m.delete_err = true;
    }
    let error = b.start("one").await.unwrap_err();
    assert!(
        matches!(error, Error::Refused(ref message) if message ==
        "Upload failed and remote cleanup is not confirmed. Inspect Duet storage and remove the staged file before preparing again."),
        "{error}"
    );
    assert!(f.commands().await.is_empty());
    assert_eq!(f.shared.machine.lock().await.files.len(), 1);
}

#[tokio::test]
async fn stop_refuses_changed_jobs_and_unconfirmed_pause_without_sending_stop() {
    // Isolated peers can wait for both reconciliation deadlines together.
    let case = |changed| async move {
        let f = Fake::new().await;
        let b = Printers::new(f.config()).unwrap();
        f.external("processing").await;
        {
            let mut m = f.shared.machine.lock().await;
            m.hold_controls = true;
            if changed {
                m.command_state = Some(("processing".into(), Some("0:/gcodes/other.gcode".into())));
            }
        }
        let error = b
            .stop("test", "0:/gcodes/external.gcode", "external.gcode", None)
            .await
            .unwrap_err();
        let expected = if changed {
            "Live job changed while Stop was pending. Read fresh status."
        } else {
            // The preliminary Pause was written, so the Stop is uncertain, not "not sent".
            PAUSE_SENT
        };
        assert!(
            matches!(error, Error::Refused(ref message) if message == expected),
            "{error}"
        );
        assert_eq!(f.commands().await, vec!["M25"]);
    };
    tokio::join!(case(false), case(true));
}

#[tokio::test]
async fn stop_waits_for_idle_and_refuses_changed_file_after_m0() {
    // Isolated peers can wait for both reconciliation deadlines together.
    let case = |changed| async move {
        let f = Fake::new().await;
        let b = Printers::new(f.config()).unwrap();
        f.external("paused").await;
        f.shared.machine.lock().await.command_state = Some((
            "busy".into(),
            if changed {
                Some("0:/gcodes/other.gcode".into())
            } else {
                None
            },
        ));
        let error = b
            .stop("test", "0:/gcodes/external.gcode", "external.gcode", None)
            .await
            .unwrap_err();
        let expected = if changed {
            "Live job changed while Stop was pending. Read fresh status."
        } else {
            "Stop is not confirmed after waiting. Read fresh status; do not repeat the command."
        };
        assert!(
            matches!(error, Error::Refused(ref message) if message == expected),
            "{error}"
        );
        assert_eq!(f.commands().await, vec!["M0"]);
    };
    tokio::join!(case(false), case(true));
}

#[tokio::test]
async fn ipv6_literal_status_read() {
    let Some(listener) = ipv6::listener().await else {
        return;
    };
    let f = Fake::with_listener(listener).await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
}

/// A TLS front for the plain fake, with its certificate as PEM.
async fn tls_front(fake: &Fake) -> (u16, String, tokio::task::JoinHandle<()>) {
    tls_front_with_certificate(fake, "127.0.0.1", false).await
}

async fn tls_front_with_certificate(
    fake: &Fake,
    name: &str,
    expired: bool,
) -> (u16, String, tokio::task::JoinHandle<()>) {
    let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
    if expired {
        params.not_before = rcgen::date_time_ymd(2000, 1, 1);
        params.not_after = rcgen::date_time_ymd(2001, 1, 1);
    }
    let signing_key = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&signing_key).unwrap();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    let target = fake
        .url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let listener = synthetic_server::listen().await;
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let (acceptor, target) = (acceptor.clone(), target.clone());
            tokio::spawn(async move {
                let Ok(mut client) = acceptor.accept(socket).await else {
                    return;
                };
                let mut printer = tokio::net::TcpStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut printer).await;
            });
        }
    });
    (port, cert.pem(), task)
}

/// Runs `printers --json` with the given file as the only system certificate trust.
async fn printers_trusting(dir: &Path, url: &str, pem: &str) -> std::process::Output {
    let config = dir.join("config.toml");
    let trust = dir.join("trust.pem");
    std::fs::write(&trust, pem).unwrap();
    let slicer = env!("CARGO_BIN_EXE_dutchman-fake-slicer");
    std::fs::write(
        &config,
        format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\npath={slicer:?}\n[[printers]]\nkind='duet'\nid='test'\nname='Test printer'\nmodel='Test model'\nurl='{url}'\npassword='secret'\nnozzle_diameter=0.4\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    tokio::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args(["printers", "--json"])
        .env("SSL_CERT_FILE", &trust)
        .env_remove("SSL_CERT_DIR")
        .output()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn https_uses_system_trust_and_refuses_an_untrusted_printer() {
    let f = Fake::new().await;
    let (port, pem, front) = tls_front(&f).await;
    let url = format!("https://127.0.0.1:{port}/duet/");
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .unwrap()
        .cert
        .pem();
    for (trust, state) in [(&other, "offline"), (&pem, "idle")] {
        let dir = tempfile::tempdir().unwrap();
        let output = printers_trusting(dir.path(), &url, trust).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reports: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reports[0]["state"], state);
        if state == "offline" {
            assert_eq!(reports[0]["detail"], "Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname.");
            assert_eq!(f.shared.machine.lock().await.connects, 0);
        }
    }
    assert_eq!(f.shared.machine.lock().await.connects, 1);
    front.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn https_refuses_to_start_without_usable_system_trust() {
    let invalid = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    for (trust, message) in [
        ("", "No system certificate trust is available for HTTPS."),
        (invalid, "Cannot load system certificate trust."),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let output = printers_trusting(dir.path(), "https://127.0.0.1:1/", trust).await;
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(message), "{error}");
    }
}

#[tokio::test]
async fn https_name_that_tls_cannot_use_is_unavailable_after_the_tunnel() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = synthetic_server::listen().await;
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        let mut tunneled = Vec::new();
        socket.read_to_end(&mut tunneled).await.unwrap();
        (String::from_utf8(request).unwrap(), tunneled)
    });
    let c = Client::new(dutchman_print::config::Printer {
        url: Some("https://-printer/".into()),
        proxy: Some(proxy),
        ..Default::default()
    })
    .unwrap();
    assert!(matches!(c.model("state").await, Err(Error::Unavailable)));
    let (request, tunneled) = server.await.unwrap();
    assert!(request.starts_with("CONNECT -printer:443 "), "{request}");
    assert!(tunneled.is_empty());
}

#[tokio::test]
async fn late_replies_from_an_old_session_leave_the_new_one_alone() {
    for refused in [false, true] {
        let f = Fake::new().await;
        let c = Arc::new(Client::new(f.config().printers.remove(0)).unwrap());
        c.model("state").await.unwrap();
        {
            let mut m = f.shared.machine.lock().await;
            m.block = Some("/rr_model".into());
            m.expire_blocked = refused;
        }
        let late = tokio::spawn({
            let c = c.clone();
            async move { c.model("state").await }
        });
        timeout(Duration::from_secs(30), f.shared.entered.notified())
            .await
            .unwrap();
        // Another request finds the session gone and logs in again.
        f.shared.machine.lock().await.keys.clear();
        c.model("state").await.unwrap();
        assert_eq!(f.shared.machine.lock().await.connects, 2);
        f.shared.release.notify_one();
        late.await.unwrap().unwrap();
        c.model("state").await.unwrap();
        // The late reply did not expire the new session, so there was no third login.
        assert_eq!(f.shared.machine.lock().await.connects, 2);
    }
}

#[tokio::test]
async fn a_session_refused_twice_is_an_authentication_failure() {
    let f = Fake::new().await;
    f.shared.machine.lock().await.unauthorized = Some("/rr_model".into());
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    assert!(matches!(c.model("state").await, Err(Error::Authentication)));
    assert_eq!(f.shared.machine.lock().await.connects, 2);
}

#[tokio::test]
async fn unconfirmed_replies_and_oversized_requests_are_unavailable() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    // A request line beyond the URL limit is never sent.
    assert!(matches!(
        c.gcode(&"x".repeat(70_000)).await,
        Err(Error::Unavailable)
    ));
    assert!(f.commands().await.is_empty());
    {
        let mut m = f.shared.machine.lock().await;
        m.replies.insert("/rr_gcode".into(), json!({"err":1}));
    }
    assert!(matches!(c.gcode("M25").await, Err(Error::Unavailable)));
    f.shared
        .machine
        .lock()
        .await
        .replies
        .insert("/rr_model".into(), json!("x".repeat(1 << 20)));
    assert!(matches!(c.model("state").await, Err(Error::Unavailable)));
}

#[tokio::test]
async fn listings_that_never_end_or_keep_the_file_are_unavailable() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    {
        let mut m = f.shared.machine.lock().await;
        for n in 0..200 {
            m.files.insert(format!("{n:03}.gcode"), b"G1".to_vec());
        }
    }
    assert!(matches!(
        c.stored("absent.gcode").await,
        Err(Error::Unavailable)
    ));
    assert_eq!(
        f.shared
            .machine
            .lock()
            .await
            .records
            .iter()
            .filter(|(p, _)| p == "/rr_filelist")
            .count(),
        64
    );
    f.shared
        .machine
        .lock()
        .await
        .replies
        .insert("/rr_delete".into(), json!({"err":1}));
    assert!(matches!(
        c.delete("000.gcode").await,
        Err(Error::Unavailable)
    ));
    assert!(f
        .shared
        .machine
        .lock()
        .await
        .files
        .contains_key("000.gcode"));
}

#[tokio::test]
async fn slow_status_and_incomplete_machine_identity_are_refused() {
    let f = Fake::new().await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    f.shared.machine.lock().await.firmware = String::new();
    assert!(matches!(
        c.review().await,
        Err(Error::Refused(message)) if message == "Machine identity, firmware, build volume, or tool information is missing. Review the printer configuration."
    ));
    // Real-time exception: each reply is within the request limit, but the whole
    // status read is not. Both client and mock timers compete with loopback I/O;
    // auto-advancing time could expire a read before its reply is delivered.
    f.shared.machine.lock().await.model_delay = Duration::from_millis(1500);
    assert!(matches!(c.snapshot().await, Err(Error::Unavailable)));
}

#[tokio::test]
async fn stalled_upload_is_unavailable() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = synthetic_server::listen().await;
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let (accepted, stalled) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut login, _) = listener.accept().await.unwrap();
        assert!(login.read(&mut [0; 4096]).await.unwrap() > 0);
        let body = r#"{"err":0,"sessionKey":1}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        login.write_all(reply.as_bytes()).await.unwrap();
        // The upload connection is accepted but its body is never read.
        let _upload = listener.accept().await.unwrap();
        accepted.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let c = Client::new(dutchman_print::config::Printer {
        url: Some(url),
        ..Default::default()
    })
    .unwrap();
    let begin = tokio::time::Instant::now();
    // Windows loopback buffers more of the body, so the stall can start later there.
    let body = vec![b'G'; 64 << 20];
    let request = timeout(Duration::from_secs(180), c.upload("part.gcode", &body));
    tokio::pin!(request);
    tokio::select! {
        reached = stalled => reached.unwrap(),
        _ = &mut request => panic!("Upload completed before the peer stalled"),
    }
    // Login has finished and the upload peer will never read or reply.
    tokio::time::pause();
    let result = request.await.unwrap();
    assert!(matches!(result, Err(Error::Unavailable)), "{result:?}");
    assert!(begin.elapsed() >= Duration::from_secs(30));
    server.abort();
}

#[test]
fn sbc_client_dropped_outside_a_runtime_sends_no_disconnect() {
    use std::io::{Read as _, Write as _};
    let listener = synthetic_server::listen_std();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut paths = Vec::new();
        for body in [r#"{"sessionKey":"k"}"#, r#"{"state":{}}"#] {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let n = socket.read(&mut request).unwrap();
            let line = String::from_utf8_lossy(&request[..n]);
            paths.push(line.split_whitespace().nth(1).unwrap().to_owned());
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        (listener, paths)
    });
    let c = Client::new(dutchman_print::config::Printer {
        kind: Some("duet-sbc".into()),
        url: Some(url),
        ..Default::default()
    })
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(c.model("state")).unwrap();
    drop(c);
    let (listener, paths) = server.join().unwrap();
    assert!(paths[0].starts_with("/machine/connect"), "{paths:?}");
    assert_eq!(paths[1], "/machine/model");
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[path = "helpers/proxy_environment.rs"]
mod proxy_environment;

#[tokio::test]
async fn proxy_environment_is_ignored() {
    if proxy_environment::check_in_child().await {
        return;
    }

    let listener = synthetic_server::listen().await;
    let f = Fake::with_listener(listener).await;
    let c = Client::new(f.config().printers.remove(0)).unwrap();
    c.snapshot().await.unwrap();
}

#[tokio::test]
async fn stalled_start_reply_is_refused_exactly_and_never_repeated() {
    // Each case owns its loopback server and state; overlap the real deadlines.
    let case = |partial| async move {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        f.shared.machine.lock().await.stall_start = Some(partial);
        let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))
            .await
            .unwrap();
        assert_eq!(result.unwrap_err().to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
        assert!(b.start("one").await.is_err());
        assert_eq!(f.commands().await.len(), 1);
    };
    tokio::join!(case(false), case(true));
}

#[tokio::test]
async fn stop_precedes_held_duet_start_pause_and_resume_replies() {
    use std::time::Duration;
    use tokio::time::timeout;
    for operation in ["start", "pause", "resume"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let b = backend(&f, dir.path()).await;
        b.clear("test").await.unwrap();
        if operation != "start" {
            b.start("one").await.unwrap();
        }
        if operation == "resume" {
            b.pause("test").await.unwrap();
        }
        f.shared.machine.lock().await.hold_reply = true;
        let held = tokio::spawn({
            let b = b.clone();
            async move {
                match operation {
                    "start" => b.start("one").await,
                    "pause" => b.pause("test").await,
                    _ => b.resume("test").await,
                }
            }
        });
        timeout(Duration::from_secs(30), f.shared.entered.notified())
            .await
            .unwrap();
        assert!(!held.is_finished());
        let live = b.printer("test").await.unwrap();
        timeout(
            Duration::from_secs(30),
            b.stop(
                "test",
                live.job_id.as_deref().unwrap(),
                live.job_name.as_deref().unwrap(),
                live.job_path.as_deref(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|c| c.as_str() == "M0")
                .count(),
            1
        );
        assert!(!held.is_finished());
        f.shared.release.notify_one();
        assert_eq!(
            timeout(Duration::from_secs(30), held)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .state,
            JobState::Cancelled
        );
        assert_eq!(b.job("one").await.unwrap().state, JobState::Cancelled);
        let commands = f.commands().await;
        assert_eq!(commands.iter().filter(|c| c.starts_with("M32 ")).count(), 1);
        assert_eq!(commands.iter().filter(|c| c.as_str() == "M0").count(), 1);
        assert_eq!(
            commands.iter().filter(|c| c.as_str() == "M24").count(),
            usize::from(operation == "resume")
        );
    }
}

#[tokio::test]
async fn lost_start_preserves_exact_message() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(&f, dir.path()).await;
    b.clear("test").await.unwrap();
    f.shared.machine.lock().await.lost = true;
    assert_eq!(b
        .start("one")
        .await
        .unwrap_err()
        .to_string(), "The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.");
    assert_eq!(b.job("one").await.unwrap().state, JobState::Printing);
    assert!(b.start("one").await.is_err());
    assert_eq!(f.commands().await, vec![start_command()]);
}

async fn certificate_failure_detail(name: &str, expired: bool, trusted: bool) {
    let f = Fake::new().await;
    let (port, pem, front) = tls_front_with_certificate(&f, name, expired).await;
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .unwrap()
        .cert
        .pem();
    let dir = tempfile::tempdir().unwrap();
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        printers_trusting(
            dir.path(),
            &format!("https://127.0.0.1:{port}/duet/"),
            if trusted { &pem } else { &other },
        ),
    )
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reports: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reports[0]["state"], "offline");
    assert_eq!(reports[0]["detail"], "Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname.");
    assert_eq!(f.shared.machine.lock().await.connects, 0);
    front.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn https_untrusted_certificate_detail() {
    certificate_failure_detail("127.0.0.1", false, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn https_expired_certificate_detail() {
    certificate_failure_detail("127.0.0.1", true, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn https_wrong_host_certificate_detail() {
    certificate_failure_detail("other.invalid", false, true).await;
}

#[tokio::test]
async fn optional_status_leaves_never_hide_a_printing_printer() {
    let f = Fake::new().await;
    f.external("processing").await;
    for (pointer, field) in [
        ("/result/heaters/1/current", "nozzle_temperature"),
        ("/result/heaters/0/current", "bed_temperature"),
        ("/result/timesLeft/file", "seconds_left"),
        ("/result/filePosition", "progress"),
        ("/result/file/fileName", "job_name"),
    ] {
        for replacement in [None, Some(Value::Null), Some(json!({"wrong":"type"}))] {
            f.shared.machine.lock().await.optional = Some((pointer.into(), replacement));
            controls::optional_list(f.config(), field).await;
        }
    }
}

#[tokio::test]
async fn unreadable_saved_files_still_allow_stop_and_are_left_alone() {
    for &file in controls::STOP_FILES {
        let f = Fake::new().await;
        f.external("processing").await;
        let (dir, app) = controls::stop_app(f.config(), file);
        controls::confirmed_stop(&app, "test").await;
        assert_eq!(f.commands().await, vec!["M25", "M0"]);
        controls::unchanged(dir.path(), file);
    }
}

#[path = "helpers/shutdown_matrix.rs"]
mod shutdown_matrix;

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_protocol_reply_at_shutdown() {
    for action in ["stop", "cancel"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let case = shutdown_matrix::Case::prepared(
            raw,
            dir.path(),
            "test",
            "one",
            &input(dir.path()),
            action,
        )
        .await;
        f.shared.machine.lock().await.hold_reply = true;

        case.drain(&f.shared.entered, &f.shared.release, "test", action)
            .await;
        assert_eq!(
            f.commands()
                .await
                .iter()
                .filter(|command| command.as_str() == "M0")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn confirmed_stop_and_cancel_drain_before_dispatch_at_shutdown() {
    for boundary in [
        shutdown_matrix::Boundary::CommandLock,
        shutdown_matrix::Boundary::LiveStatus,
    ] {
        for action in ["stop", "cancel"] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let raw = Arc::new(Printers::new(f.config()).unwrap());
            let root = dir.path();
            let (case, pending) = shutdown_matrix::Case::pending_prepared(
                raw,
                root,
                "test",
                "one",
                &input(dir.path()),
                action,
                boundary,
            )
            .await;
            let drain = case.drain(&pending.entered, &pending.release, "test", action);
            // No protocol Stop has been sent before the boundary is released.
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c.as_str() == "M0")
                    .count(),
                0
            );
            drain.await;
            assert_eq!(
                f.commands()
                    .await
                    .iter()
                    .filter(|c| c.as_str() == "M0")
                    .count(),
                1
            );
        }
    }
}

#[path = "helpers/duet_outcomes.rs"]
mod duet_outcomes;

#[tokio::test]
async fn controls_before_first_write_preserve_history_and_bed_clearance() {
    // Each case owns its printer, server, and files, so the real waits can overlap.
    let case = |action: &'static str, failure: &'static str| async move {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let case = duet_outcomes::Case::new(raw, dir.path(), &input(dir.path()), action).await;
        let before = f.commands().await;
        {
            let mut m = f.shared.machine.lock().await;
            if failure == "login refused" {
                m.keys.clear();
                m.password = Some("refused-password".into());
            } else {
                m.block = Some("/rr_model".into());
            }
        }
        case.dispatch(false).await;
        if failure == "deadline" {
            f.shared.release.notify_one();
        } else {
            f.shared.machine.lock().await.password = Some("secret".into());
        }
        case.unchanged().await;
        assert_eq!(f.commands().await, before, "{action}: {failure}");
    };
    futures_util::future::join_all(
        ["stop", "cancel", "pause", "resume"]
            .into_iter()
            .flat_map(|action| ["login refused", "deadline"].map(|failure| case(action, failure))),
    )
    .await;
}

#[tokio::test]
async fn preliminary_pause_then_failed_stop_is_uncertain_and_never_resent() {
    for action in ["stop", "cancel"] {
        for failure in ["refused", "timed out", "connection lost"] {
            let f = Fake::new().await;
            let dir = tempfile::tempdir().unwrap();
            let raw = Arc::new(Printers::new(f.config()).unwrap());
            let case = duet_outcomes::Case::new(raw, dir.path(), &input(dir.path()), action).await;
            f.shared.machine.lock().await.stop_failure = Some(failure.into());
            case.dispatch(true).await;
            assert_eq!(
                case.safety.printer("test").await.unwrap().needs_clearing,
                Some(true)
            );
            assert_eq!(
                f.commands().await,
                vec![start_command(), "M25".into(), "M0".into()],
                "{action}: {failure}"
            );
        }
    }
}

#[tokio::test]
async fn already_paused_stop_and_cancel_send_only_m0() {
    for action in ["stop", "cancel"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let case = duet_outcomes::Case::new(raw, dir.path(), &input(dir.path()), action).await;
        case.safety.pause("test").await.unwrap();
        let before = f.commands().await.len();
        let live = case.safety.printer("test").await.unwrap();
        if action == "stop" {
            case.safety
                .stop(
                    "test",
                    live.job_id.as_deref().unwrap(),
                    live.job_name.as_deref().unwrap(),
                    live.job_path.as_deref(),
                )
                .await
                .unwrap();
        } else {
            case.safety.cancel("one").await.unwrap();
        }
        assert_eq!(&f.commands().await[before..], &["M0"]);
    }
}

#[tokio::test]
async fn preliminary_pause_exhausting_stop_budget_is_uncertain() {
    for action in ["stop", "cancel"] {
        let f = Fake::new().await;
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let case = duet_outcomes::Case::new(raw, dir.path(), &input(dir.path()), action).await;
        f.shared.machine.lock().await.hold_controls = true;
        case.dispatch(true).await;
        assert_eq!(
            case.safety.printer("test").await.unwrap().needs_clearing,
            Some(true)
        );
        assert_eq!(f.commands().await, vec![start_command(), "M25".into()]);
    }
}

#[path = "helpers/cura.rs"]
mod cura;

#[tokio::test]
async fn cura_job_starts_only_while_its_files_are_unchanged() {
    let f = Fake::new().await;
    let dir = tempfile::tempdir().unwrap();
    let b = cura::ready(f.config(), dir.path()).await;
    assert!(f.commands().await.is_empty());
    cura::start(&b).await;
    assert_eq!(f.commands().await.len(), 1);
    // Cancel must go out even when the Cura files are gone.
    std::fs::remove_file(dir.path().join("quality.json")).unwrap();
    assert_eq!(b.cancel("one").await.unwrap().state, JobState::Cancelled);
}

#[path = "helpers/sliced.rs"]
mod sliced;

#[tokio::test]
async fn sliced_gcode_starts_and_stops_without_a_slicer() {
    let f = Fake::new().await;
    let started = sliced::start(f.config()).await;
    let sent = f.commands().await.len();
    assert!(sent > 0);
    sliced::stop(&started).await;
    assert!(f.commands().await.len() > sent);
}

#[tokio::test]
async fn sliced_gcode_sends_the_bytes_that_were_checked() {
    let f = Fake::new().await;
    sliced::sends_the_checked_bytes(f.config(), "/rr_filelist").await;
}

#[path = "helpers/twin.rs"]
mod twin;

#[tokio::test]
async fn a_shared_file_waits_until_both_printers_have_a_setup_name() {
    let (a, b) = (Fake::new().await, Fake::new().await);
    for named in [0, 1] {
        twin::waits_without_setup(twin::pair(a.config(), b.config()), named).await;
    }
}

#[tokio::test]
async fn an_identical_twin_starts_a_shared_file_only_on_dispatch() {
    let (a, b) = (Fake::new().await, Fake::new().await);
    let offered = twin::offer(twin::pair(a.config(), b.config())).await;
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
    offered.dispatch().await;
    assert!(a.commands().await.is_empty());
    assert!(!b.commands().await.is_empty());
}

#[tokio::test]
async fn stop_reaches_a_live_file_while_busy_but_not_after_an_emergency_stop() {
    let f = Fake::new().await;
    f.external("busy").await;
    let (_dir, app) = controls::stop_app(f.config(), None);
    controls::confirmed_stop_while(&app, "test", "busy").await;
    assert_eq!(f.commands().await, vec!["M25", "M0"]);

    let f = Fake::new().await;
    f.external("halted").await;
    let safety = Safety::new(Arc::new(Printers::new(f.config()).unwrap()));
    let intent = dutchman_print::confirmation::Intent {
        action: "stop".into(),
        printer: "test".into(),
        job: None,
    };
    let refusal = dutchman_print::confirmation::Confirmations::new(None)
        .issue(&safety, intent, Duration::ZERO, Duration::from_secs(60))
        .await
        .unwrap_err();
    assert!(
        matches!(refusal, Error::NotSent(ref message)
            if message == "No print job is running on this printer. Nothing was sent."),
        "{refusal}"
    );
    assert!(f.commands().await.is_empty());
}
