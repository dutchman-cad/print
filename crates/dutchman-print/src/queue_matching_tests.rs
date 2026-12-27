//! Matching exclusions and bed-check allocation. No machine action is sent.
use super::*;
use crate::backend::{coverage_tests::Bare, Backend, Estimate, Reply};

/// Use simulated printer configuration and status, with the existing canned jobs.
/// Control refusals are independent of the last idle status cached by Safety.
struct Fleet {
    simulated: crate::simulated::Simulated,
    source_kind: std::sync::Mutex<String>,
    refused: HashSet<String>,
    without_start: HashSet<String>,
}

impl Backend for Fleet {
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        let (mut kind, options) = self.simulated.queue_profile(printer)?;
        if printer == "p" {
            kind = self.source_kind.lock().unwrap().clone();
        }
        Some((kind, options))
    }

    fn controls(&self, printer: &str) -> Vec<&'static str> {
        let mut controls = self.simulated.controls(printer);
        if self.without_start.contains(printer) {
            controls.retain(|control| *control != "start");
        }
        controls
    }

    fn check_action(&self, printer: &str, action: &str) -> Result<(), Error> {
        if action == "start" && self.refused.contains(printer) {
            return Err(Error::Unavailable);
        }
        if self.controls(printer).contains(&action) {
            Ok(())
        } else {
            Err(Error::NotSent("Start is not supported yet.".into()))
        }
    }

    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async {
            let mut printers = self.simulated.printers().await?;
            for printer in &mut printers {
                printer.controls = self
                    .controls(&printer.id)
                    .into_iter()
                    .map(String::from)
                    .collect();
            }
            Ok(printers)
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

    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.job(id)
    }

    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.start(id)
    }

    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.cancel(id)
    }

    fn pause<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.pause(id)
    }

    fn resume<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Bare.resume(id)
    }

    fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Bare.forget(id)
    }
}

fn fleet() -> Fleet {
    let config = crate::config::Config::from_text(
        "[backend]\nkind='simulated'\n\
         [[printers]]\nid='p'\nname='A'\nmodel='Example'\n\
         printer_profile='machine'\nprint_profile='quality'\nfilament_profile='PLA'\n\
         [[printers]]\nid='b'\nname='B'\nmodel='Example'\n\
         printer_profile='machine'\nprint_profile='quality'\nfilament_profile='PLA'\n",
        None,
    )
    .unwrap();
    Fleet {
        simulated: crate::simulated::Simulated::new(
            config,
            Arc::new(crate::simulated::SystemClock::default()),
        )
        .unwrap(),
        source_kind: std::sync::Mutex::new("simulated".into()),
        refused: HashSet::new(),
        without_start: HashSet::new(),
    }
}

async fn app(dir: &std::path::Path, fleet: Arc<Fleet>) -> Shared {
    let app = super::super::coverage_tests::app_with(dir, fleet);
    for id in ["ready", "done", "missing", "second"] {
        app.saved.lock().await.insert(
            id.into(),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
    }
    app
}

async fn summaries(ids: &[&str]) -> HashMap<String, JobSummary> {
    let mut jobs = HashMap::new();
    for id in ids {
        jobs.insert((*id).into(), (&Bare.job(id).await.unwrap()).into());
    }
    jobs
}

#[tokio::test]
async fn matching_rejects_each_incompatible_change() {
    for case in [
        "attempted",
        "not idle",
        "clearance unknown",
        "bed needs clearing",
        "no start control",
        "wrong target",
        "bound to another printer",
        "job not ready",
        "job missing",
        "printer profile",
        "print profile",
        "filament profile",
        "backend kind",
        "profile filter",
        "kind filter",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fleet = Arc::new(fleet());
        let app = app(dir.path(), fleet.clone()).await;
        let mut entry = coverage_tests::entry("ready");
        let mut printer = crate::backend::coverage_tests::printer();
        printer.id = "b".into();
        assert!(matches(&app, &entry, &printer).await, "baseline: {case}");

        match case {
            "attempted" => entry.attempted = true,
            "not idle" => printer.state = PrinterState::Busy,
            "clearance unknown" => printer.needs_clearing = None,
            "bed needs clearing" => printer.needs_clearing = Some(true),
            "no start control" => printer.controls.retain(|control| control != "start"),
            "wrong target" => entry.target = "p".into(),
            "bound to another printer" => entry.prepared = Some("ready".into()),
            "job not ready" => entry.job = "done".into(),
            "job missing" => entry.job = "missing".into(),
            "printer profile" | "print profile" | "filament profile" => {
                let mut saved = app.saved.lock().await;
                let options = &mut saved.get_mut(&entry.job).unwrap().options;
                match case {
                    "printer profile" => options.printer_profile = Some("other".into()),
                    "print profile" => options.print_profile = Some("other".into()),
                    "filament profile" => options.filament_profile = Some("other".into()),
                    _ => unreachable!(),
                }
            }
            "backend kind" => {
                *fleet.source_kind.lock().unwrap() = "moonraker".into();
            }
            "profile filter" => entry.profile = Some("other".into()),
            "kind filter" => entry.kind = Some("other".into()),
            _ => unreachable!(),
        }
        assert!(!matches(&app, &entry, &printer).await, "accepted: {case}");
    }
}

#[tokio::test]
async fn bed_checks_skip_reserved_and_unstartable_printers() {
    for refusal in ["available", "unavailable", "no start control"] {
        let dir = tempfile::tempdir().unwrap();
        let mut fleet = fleet();
        match refusal {
            "available" => {}
            "unavailable" => {
                fleet.refused.insert("b".into());
            }
            "no start control" => {
                fleet.without_start.insert("b".into());
            }
            _ => unreachable!(),
        }
        let app = app(dir.path(), Arc::new(fleet)).await;
        let printers = app.backend.printers().await.unwrap();
        assert_eq!(printers.len(), 2);
        assert!(printers.iter().all(|printer| {
            printer.state == PrinterState::Idle && printer.needs_clearing == Some(true)
        }));
        assert_eq!(
            app.backend.beds().await,
            vec![("p".into(), true), ("b".into(), true)]
        );
        let mut reserved = coverage_tests::entry("reserved");
        reserved.id = "c".repeat(32);
        reserved.attempted = true;
        reserved.prepared = Some("reserved".into());
        let waiting = coverage_tests::entry("ready");
        let jobs = summaries(&["ready", "reserved"]).await;
        // Put the reservation last: it must apply before allocating the first entry.
        let checks = bed_checks(&app, &[waiting.clone(), reserved], &jobs).await;
        let expected = if refusal == "available" {
            HashMap::from([(waiting.id, "b".into())])
        } else {
            HashMap::new()
        };
        assert_eq!(checks, expected, "bed checks: {refusal}");
    }
}

#[tokio::test]
async fn bed_checks_assign_distinct_printers_in_queue_order() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), Arc::new(fleet())).await;
    app.backend.printers().await.unwrap();
    let mut first = coverage_tests::entry("ready");
    first.target = "p".into();
    let mut second = coverage_tests::entry("second");
    second.id = "b".repeat(32);
    let jobs = summaries(&["ready", "second"]).await;
    let checks = bed_checks(&app, &[first.clone(), second.clone()], &jobs).await;
    assert_eq!(
        checks,
        HashMap::from([
            (first.id.clone(), "p".into()),
            (second.id.clone(), "b".into()),
        ]),
        "first entry takes A; second takes B"
    );
    // Reversing FIFO gives the unrestricted entry first choice of both beds.
    let checks = bed_checks(&app, &[second.clone(), first], &jobs).await;
    assert_eq!(
        checks,
        HashMap::from([(second.id, "p".into())]),
        "first unrestricted entry takes the first bed hint"
    );
}
