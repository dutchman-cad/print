//! Optional private cost snapshots. Machine actions never wait on this module.
use crate::backend::{Backend, Estimate, Job, JobState};
use crate::cost::Cost;
use crate::history::Record;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt as _;

const MAX_BYTES: u64 = 64 * 1024;
static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[derive(Default, Deserialize, Serialize)]
struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost: Option<Cost>,
}
fn path(root: &Path, r: &Record) -> PathBuf {
    let key = format!(
        "{}\n{}\n{}",
        r.printer,
        r.job_id.as_deref().unwrap_or_default(),
        r.started_at.as_deref().unwrap_or_default()
    );
    root.join(format!("cost-{}.json", crate::safety::hash(key.as_bytes())))
}
async fn read(root: &Path, r: &Record) -> Result<Saved, ()> {
    let path = path(root, r);
    match tokio::fs::symlink_metadata(&path).await {
        Ok(m) if !m.file_type().is_file() || m.len() > MAX_BYTES => return Err(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(_) => return Err(()),
        _ => {}
    }
    let file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(_) => return Err(()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| ())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(());
    }
    parse_saved(&bytes)
}

fn parse_saved(bytes: &[u8]) -> Result<Saved, ()> {
    let saved: Saved = serde_json::from_slice(bytes).map_err(|_| ())?;
    if saved.progress.is_some_and(|p| p > 1_000_000) {
        return Err(());
    }
    if let Some(c) = &saved.cost {
        if c.materials.len() > 64 || c.missing.len() > 256 || c.notes.len() > 256 {
            return Err(());
        }
        let sum = [c.filament, c.power, c.machine_hours, c.failed_prints]
            .into_iter()
            .flatten()
            .try_fold(0u64, |s, v| s.checked_add(v));
        let allocated = c
            .materials
            .iter()
            .filter_map(|p| p.amount)
            .try_fold(0u64, |s, v| s.checked_add(v));
        if sum != Some(c.total)
            || allocated.is_none_or(|v| v > c.filament.unwrap_or(0))
            || c.materials.iter().any(|p| {
                p.profile.as_ref().is_some_and(|s| s.len() > 256)
                    || p.material.as_ref().is_some_and(|s| s.len() > 256)
            })
        {
            return Err(());
        }
    }
    Ok(saved)
}
/// Doctor reads the same bounded schema without changing cost records.
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_BYTES && parse_saved(bytes).is_ok()
}
/// Called only by the existing asynchronous history worker, outside safety locks.
pub(crate) async fn observe(root: &Path, record: &Record, job: &Job, backend: &dyn Backend) {
    observe_in(root, record, job, backend, &WRITER).await;
}
async fn observe_in(
    root: &Path,
    record: &Record,
    job: &Job,
    backend: &dyn Backend,
    writer: &tokio::sync::Mutex<()>,
) {
    if backend.cost_settings(&record.printer).is_none() {
        return;
    }
    let work = async {
        let _writer = writer.lock().await;
        let mut saved = read(root, record).await?;
        if saved.cost.is_some() {
            return Ok::<_, ()>(());
        }
        let known = saved.progress;
        // Some printers report 0 again once a print was stopped.
        saved.progress = job
            .progress
            .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
            .map(|p| (p * 1_000_000.0).round() as u64)
            .max(known);
        let ended = matches!(
            job.state,
            JobState::Done | JobState::Failed | JobState::Cancelled | JobState::Ended
        );
        // Status is read every few seconds; a write for each percent is enough.
        if !ended && known.is_some_and(|k| saved.progress.unwrap_or(0) < k + 10_000) {
            return Ok(());
        }
        if ended {
            if let Some(settings) = backend.cost_settings(&record.printer) {
                let estimate = record.estimate.as_ref().unwrap_or(&job.estimate);
                let mut cost = settings.estimate(estimate).map_err(|_| ())?;
                if job.state != JobState::Done {
                    cost.estimated = true;
                    cost.notes
                        .push("Cost is an estimate at the last known progress.".into());
                    if let Some(progress) = saved.progress {
                        cost.scale(progress, 1_000_000).map_err(|_| ())?;
                    } else if record.started_at.is_none() {
                        cost.scale(0, 1).map_err(|_| ())?;
                    } else {
                        cost = Cost {
                            currency: cost.currency,
                            estimated: true,
                            missing: vec!["last known progress".into()],
                            notes: cost.notes,
                            ..Cost::default()
                        };
                    }
                }
                saved.cost = Some(cost);
            }
        }
        let bytes = serde_json::to_vec(&saved).map_err(|_| ())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(());
        }
        crate::safety::write_state(&path(root, record), &bytes)
            .await
            .map_err(|_| ())
    };
    if !matches!(
        tokio::time::timeout(Duration::from_millis(250), work).await,
        Ok(Ok(()))
    ) {
        log_line!("Cannot save print cost. Check cost files in the private data folder; printer actions and history are unaffected.");
    }
}
/// Failure affects only optional cost fields, never a history response. False when the time
/// was not enough to look at every record.
pub(crate) async fn attach(root: &Path, records: &mut [Record], limit: Duration) -> bool {
    let work = async {
        use futures_util::StreamExt as _;
        // One look at the folder: without saved costs there is nothing to open.
        let mut saved = std::collections::HashSet::new();
        let Ok(mut folder) = tokio::fs::read_dir(root).await else {
            return;
        };
        for _ in 0..10_000 {
            let Ok(Some(entry)) = folder.next_entry().await else {
                break;
            };
            if entry.file_name().to_string_lossy().starts_with("cost-") {
                saved.insert(entry.path());
            }
        }
        let saved = &saved;
        futures_util::stream::iter(records.iter_mut())
            .for_each_concurrent(16, |r| async move {
                if r.job_id.is_some() && r.cost.is_none() && saved.contains(&path(root, r)) {
                    r.cost = read(root, r).await.ok().and_then(|s| s.cost);
                }
            })
            .await;
    };
    tokio::time::timeout(limit, work).await.is_ok()
}
/// Preserve the selected profile in measurement metadata, without inventing a split.
pub(crate) fn profile(estimate: &mut Estimate, selected: Option<&str>) {
    if estimate.cost_filaments.len() == 1 {
        if let Some(f) = estimate.cost_filaments.first_mut() {
            if f.profile.is_none() {
                f.profile = selected.map(str::to_owned);
            }
        }
    }
}

pub(crate) fn csv_header(records: &[Record]) -> &'static str {
    if records.iter().any(|r| r.cost.is_some()) {
        ",cost_currency,cost_total,cost_filament,cost_power,cost_machine_hours,cost_failed_prints,cost_estimated,cost_missing"
    } else {
        ""
    }
}
pub(crate) fn csv_cells(r: &Record) -> [Option<String>; 8] {
    let c = r.cost.as_ref();
    [
        c.and_then(|c| c.currency.clone()),
        c.map(|c| c.total.to_string()),
        c.and_then(|c| c.filament).map(|v| v.to_string()),
        c.and_then(|c| c.power).map(|v| v.to_string()),
        c.and_then(|c| c.machine_hours).map(|v| v.to_string()),
        c.and_then(|c| c.failed_prints).map(|v| v.to_string()),
        c.map(|c| c.estimated.to_string()),
        c.map(|c| c.missing.join("; ")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::Options,
        cost::Price,
        safety::Safety,
        simulated::{Clock, Simulated},
    };
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };

    struct TestClock(AtomicU64);
    impl Clock for TestClock {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.load(Ordering::SeqCst))
        }
    }
    fn config() -> crate::config::Config {
        crate::config::Config::from_text("[backend]\nkind='simulated'\n[cost]\ncurrency='USD'\nfilament_per_kg=20\npower_per_kwh=0.2\nfailed_share=0.05\n[[printers]]\nid='p'\nname='P'\nmodel='P'\naverage_watts=100\nper_hour=2", None).unwrap()
    }
    #[tokio::test]
    async fn cost_simulated_review_finish_and_changed_prices() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.3mf");
        tokio::fs::write(&input, vec![b' '; 1000]).await.unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(0)));
        let backend = Arc::new(Simulated::new(config(), clock.clone()).unwrap());
        let safety = Safety::new(backend.clone()).with_history(root.path().to_owned());
        let estimate = safety
            .prepare("job", &input, "p", Options::default())
            .await
            .unwrap();
        let review = estimate.cost.unwrap();
        assert_eq!(
            safety.job("job").await.unwrap().estimate.cost,
            Some(review.clone())
        );
        safety.clear("p").await.unwrap();
        safety.start("job").await.unwrap();
        safety.flush_history().await;
        clock.0.store(120, Ordering::SeqCst);
        assert_eq!(safety.job("job").await.unwrap().state, JobState::Done);
        safety.flush_history().await;
        let records = crate::history::query(root.path(), &crate::history::Filter::default())
            .await
            .unwrap();
        let record = records
            .iter()
            .find(|r| r.job_id.as_deref() == Some("job"))
            .unwrap();
        assert_eq!(record.cost, Some(review.clone()));
        let journal = tokio::fs::read(root.path().join("history.jsonl"))
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&journal).contains("\"cost\""));
        let mut changed = config();
        changed.cost.as_mut().unwrap().filament_per_kg = Some(Price(999_000_000));
        let report = crate::cost_cli::summarize(
            std::slice::from_ref(record),
            &changed,
            crate::cost_cli::Group::Printer,
            true,
        )
        .unwrap();
        assert_eq!(report.groups[0].total, review.total);
        assert!(report.current_price_jobs.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                tokio::fs::metadata(path(root.path(), record))
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
    }
    #[tokio::test]
    async fn cost_damage_does_not_block_stop_cancel_or_history() {
        for action in ["stop", "cancel"] {
            let root = tempfile::tempdir().unwrap();
            let input = root.path().join("input.3mf");
            tokio::fs::write(&input, b"local test input").await.unwrap();
            let backend =
                Arc::new(Simulated::new(config(), Arc::new(TestClock(AtomicU64::new(0)))).unwrap());
            let safety = Safety::new(backend).with_history(root.path().to_owned());
            safety
                .prepare("job", &input, "p", Options::default())
                .await
                .unwrap();
            safety.clear("p").await.unwrap();
            safety.start("job").await.unwrap();
            safety.flush_history().await;
            // The key is based on the pending history execution, not a private path or job name.
            let pending = tokio::fs::read(root.path().join("history-pending.json"))
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&pending).unwrap();
            // Find the record without depending on the pending file's wrapper.
            fn find(v: &serde_json::Value) -> Option<Record> {
                if let Ok(r) = serde_json::from_value::<Record>(v.clone()) {
                    return Some(r);
                }
                match v {
                    serde_json::Value::Object(m) => m.values().find_map(find),
                    serde_json::Value::Array(a) => a.iter().find_map(find),
                    _ => None,
                }
            }
            let record = find(&value).unwrap();
            crate::safety::write_state(&path(root.path(), &record), b"{damaged")
                .await
                .unwrap();
            let result = if action == "stop" {
                safety.stop("p", "job", "input.3mf", None).await.map(|_| ())
            } else {
                safety.cancel("job").await.map(|_| ())
            };
            assert!(result.is_ok());
            safety.flush_history().await;
            let records = crate::history::query(root.path(), &crate::history::Filter::default())
                .await
                .unwrap();
            assert!(records
                .iter()
                .any(|r| r.job_id.as_deref() == Some("job") && r.cost.is_none()));
        }
    }
    #[tokio::test]
    async fn a_busy_history_holds_up_no_job_read_and_no_cancel() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.3mf");
        tokio::fs::write(&input, b"local test input").await.unwrap();
        let backend =
            Arc::new(Simulated::new(config(), Arc::new(TestClock(AtomicU64::new(0)))).unwrap());
        let safety = Safety::new(backend).with_history(root.path().to_owned());
        safety
            .prepare("job", &input, "p", Options::default())
            .await
            .unwrap();
        safety.clear("p").await.unwrap();
        safety.start("job").await.unwrap();
        safety.flush_history().await;
        let busy = safety.hold_history_records().await;
        let job = tokio::time::timeout(Duration::from_secs(5), safety.job("job"))
            .await
            .unwrap()
            .unwrap();
        assert!(job.estimate.cost.is_none());
        drop(busy);
        assert!(safety.job("job").await.unwrap().estimate.cost.is_some());
        assert!(safety.cancel("job").await.is_ok());
    }
    #[tokio::test]
    async fn without_prices_nothing_about_filaments_or_cost_is_shown_or_saved() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.3mf");
        tokio::fs::write(&input, b"local test input").await.unwrap();
        let mut config = config();
        config.cost = None;
        let clock = Arc::new(TestClock(AtomicU64::new(0)));
        let safety = Safety::new(Arc::new(Simulated::new(config, clock.clone()).unwrap()))
            .with_history(root.path().to_owned());
        let estimate = safety
            .prepare("job", &input, "p", Options::default())
            .await
            .unwrap();
        assert!(estimate.cost_filaments.is_empty() && estimate.cost.is_none());
        safety.clear("p").await.unwrap();
        safety.start("job").await.unwrap();
        clock.0.store(3600, Ordering::SeqCst);
        let job = safety.job("job").await.unwrap();
        assert!(job.estimate.cost_filaments.is_empty() && job.estimate.cost.is_none());
        safety.flush_history().await;
        assert!(std::fs::read_dir(root.path()).unwrap().all(|f| !f
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("cost-")));
    }
    #[tokio::test]
    async fn cost_stopped_print_uses_last_progress_and_csv_guards_cost_cells() {
        let root = tempfile::tempdir().unwrap();
        let backend = Simulated::new(config(), Arc::new(TestClock(AtomicU64::new(0)))).unwrap();
        let record: Record = serde_json::from_value(serde_json::json!({"printer":"p","printer_kind":"simulated","job_id":"job","outcome":"stopped","started_at":"2026-12-01T00:00:00Z","ended_at":"2026-12-01T00:01:00Z","estimate":{"filament_g":100.0}})).unwrap();
        let mut job = Job {
            id: "job".into(),
            printer: "p".into(),
            name: "Part".into(),
            state: JobState::Printing,
            progress: Some(0.25),
            estimate: record.estimate.clone().unwrap(),
            seconds_left: None,
            detail: None,
        };
        observe(root.path(), &record, &job, &backend).await;
        job.state = JobState::Cancelled;
        job.progress = Some(0.0);
        observe(root.path(), &record, &job, &backend).await;
        let mut cost = read(root.path(), &record).await.unwrap().cost.unwrap();
        assert_eq!(cost.filament, Some(500_000));
        assert!(cost.estimated);
        cost.currency = Some("=USD".into());
        cost.missing = vec!["+price".into()];
        let mut record = record;
        record.cost = Some(cost);
        let csv = crate::history::csv(&[record]);
        assert!(csv.contains("cost_currency,cost_total"));
        assert!(csv.contains("'=USD"));
        assert!(csv.contains("'+price"));
    }
}

#[cfg(test)]
mod file_limit_tests {
    use super::*;
    #[tokio::test]
    async fn cost_file_limits_invalid_totals_and_unknown_fields() {
        let root = tempfile::tempdir().unwrap();
        let record: Record = serde_json::from_value(serde_json::json!({"printer":"p","printer_kind":"simulated","job_id":"j","outcome":"done","ended_at":"2026-12-01T00:00:00Z"})).unwrap();
        let target = path(root.path(), &record);
        let mut value = serde_json::to_value(Saved {
            progress: Some(1_000_000),
            cost: Some(Cost::default()),
        })
        .unwrap();
        value["future"] = serde_json::json!(true);
        crate::safety::write_state(&target, &serde_json::to_vec(&value).unwrap())
            .await
            .unwrap();
        assert!(read(root.path(), &record).await.is_ok());
        value["cost"]["total"] = serde_json::json!(1);
        crate::safety::write_state(&target, &serde_json::to_vec(&value).unwrap())
            .await
            .unwrap();
        assert!(read(root.path(), &record).await.is_err());
        crate::safety::write_state(&target, &vec![b' '; MAX_BYTES as usize + 1])
            .await
            .unwrap();
        assert!(read(root.path(), &record).await.is_err());
        let mut records = vec![record];
        assert!(attach(root.path(), &mut records, Duration::from_secs(30)).await);
        assert!(records[0].cost.is_none());
    }
}

#[cfg(test)]
mod stack_tests {
    use super::*;
    use crate::backend::Options;
    use crate::simulated::{Clock, Simulated};
    use std::sync::Arc;
    struct Frozen;
    impl Clock for Frozen {
        fn now(&self) -> Duration {
            Duration::from_secs(1)
        }
    }
    #[tokio::test]
    async fn stack_cost_waiting_for_storage_does_not_delay_stop_or_cancel() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.3mf");
        tokio::fs::write(&input, b"local model").await.unwrap();
        let config = toml::from_str("[backend]\nkind='simulated'\n[cost]\ncurrency='USD'\nfilament_per_kg=20\n[[printers]]\nid='p'\nname='P'\nmodel='Example'\n").unwrap();
        let backend = Arc::new(Simulated::new(config, Arc::new(Frozen)).unwrap());
        let safety = crate::safety::Safety::new(backend.clone()).with_history(root.path().into());
        for action in ["stop", "cancel"] {
            safety
                .prepare(action, &input, "p", Options::default())
                .await
                .unwrap();
            safety.clear("p").await.unwrap();
            let job = safety.start(action).await.unwrap();
            safety.flush_history().await;
            let record: Record = serde_json::from_value(serde_json::json!({
                "printer":"p", "printer_kind":"simulated", "job_id":action,
                "outcome":"", "ended_at":"", "estimate":job.estimate
            }))
            .unwrap();
            let writer = tokio::sync::Mutex::new(());
            let held = writer.lock().await;
            let calculation = observe_in(root.path(), &record, &job, backend.as_ref(), &writer);
            tokio::pin!(calculation);
            // Poll the cost worker onto its pending write, without a sleep or filesystem race.
            std::future::poll_fn(|context| {
                assert!(std::future::Future::poll(calculation.as_mut(), context).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            let control = async {
                if action == "stop" {
                    let live = safety.printer("p").await.unwrap();
                    safety
                        .stop(
                            "p",
                            live.job_id.as_deref().unwrap(),
                            live.job_name.as_deref().unwrap(),
                            live.job_path.as_deref(),
                        )
                        .await
                        .unwrap();
                } else {
                    safety.cancel(action).await.unwrap();
                }
            };
            tokio::time::timeout(Duration::from_secs(1), control)
                .await
                .unwrap();
            drop(held);
            calculation.await;
        }
        safety.shutdown().await.unwrap();
    }
}
