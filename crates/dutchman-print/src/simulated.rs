//! In-memory demonstration backend. Optional external slicing; no printer connections.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::backend::{
    Backend, Error, Estimate, Job, JobState, JobSummary, Options, Printer, PrinterState, Reply,
};

use crate::upload::ModelKind;

pub trait Clock: Send + Sync {
    fn now(&self) -> Duration;
    /// Time for confirmation lifetimes and replay retention. Test clocks may advance it.
    fn confirmation_now(&self) -> Duration {
        self.now()
    }
}

pub struct WallClock;
impl Clock for WallClock {
    fn now(&self) -> Duration {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
    }
    fn confirmation_now(&self) -> Duration {
        static ORIGIN: std::sync::OnceLock<(Duration, Instant)> = std::sync::OnceLock::new();
        let (epoch, started) = ORIGIN.get_or_init(|| (self.now(), Instant::now()));
        epoch.saturating_add(started.elapsed())
    }
}

pub struct SystemClock(Instant);
impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Running {
    job: Job,
    created: Duration,
    elapsed: Duration,
    since: Option<Duration>,
}

pub struct Simulated {
    costs: BTreeMap<String, crate::cost::Settings>,
    printers: Vec<crate::config::Printer>,
    jobs: Mutex<BTreeMap<String, Running>>,
    clock: Arc<dyn Clock>,
    slicers: BTreeMap<String, crate::slicer::Slicer>,
    /// Printers that take only files that are already sliced.
    sliced_only: BTreeSet<String>,
    /// Printers whose configured external job has been stopped.
    ended_external: Mutex<BTreeSet<String>>,
    fits: crate::sliced_fit::Fits,
}

/// Identity of the job a scenario printer reports without Print having started it.
const EXTERNAL_ID: &str = "external";

impl Simulated {
    pub fn new(config: crate::config::Config, clock: Arc<dyn Clock>) -> Result<Self, String> {
        config.validate()?;
        let mut slicers = BTreeMap::new();
        if config.backend.slice {
            for printer in config.printers.iter().filter(|p| !config.sliced_only(p)) {
                slicers.insert(
                    printer.id.clone(),
                    crate::slicer::Slicer::new(config.slicer_for(printer)?.clone())?,
                );
            }
        }
        let sliced_only = config
            .printers
            .iter()
            .filter(|p| config.sliced_only(p))
            .map(|p| p.id.clone())
            .collect();
        let costs = config
            .printers
            .iter()
            .filter_map(|p| {
                crate::cost::Settings::from_config(&config, &p.id).map(|s| (p.id.clone(), s))
            })
            .collect();
        Ok(Self {
            costs,
            slicers,
            sliced_only,
            printers: config.printers,
            jobs: Mutex::new(BTreeMap::new()),
            ended_external: Mutex::new(BTreeSet::new()),
            fits: Default::default(),
            clock,
        })
    }

    fn config(&self, printer: &str) -> Option<&crate::config::Printer> {
        self.printers.iter().find(|p| p.id == printer)
    }

    fn offline(&self, printer: &str) -> bool {
        self.config(printer).is_some_and(|p| p.offline)
    }

    /// A scripted control scenario for this printer: nothing sent, or an uncertain outcome.
    fn scripted(&self, printer: &str, action: &str) -> Result<(), Error> {
        let Some(config) = self.config(printer) else {
            return Ok(());
        };
        if config.unsent_controls.iter().any(|c| c == action) {
            return Err(Error::NotSent(format!(
                "The simulated {action} was not sent. Read fresh status before another action."
            )));
        }
        if config.uncertain_controls.iter().any(|c| c == action) {
            return Err(Error::Failed(format!(
                "The simulated {action} outcome is uncertain. Read fresh status before another action."
            )));
        }
        Ok(())
    }

    /// The external job name while the printer still reports it.
    fn external(&self, printer: &str) -> Option<&str> {
        let name = self.config(printer)?.external_job.as_deref()?;
        let ended = self.ended_external.lock().ok()?;
        (!ended.contains(printer)).then_some(name)
    }

    /// Start-blocking scenario for this printer, as the real backends refuse it.
    fn refuse_start(&self, printer: &str) -> Result<(), Error> {
        if self.offline(printer) {
            return Err(Error::Unavailable);
        }
        match self.config(printer).and_then(|p| p.fault.as_deref()) {
            Some("error") => {
                return Err(Error::Refused(
                    "The printer reports an error. Clear it on the printer first.".into(),
                ))
            }
            Some(_) => {
                return Err(Error::Refused(
                    "The printer needs attention. Check it first.".into(),
                ))
            }
            None => {}
        }
        if self.external(printer).is_some() {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// CLI snapshots contain only simulation state, never backend credentials.
    pub fn restore(&self, path: &Path) -> Result<(), String> {
        self.restore_inner(path, false)
    }
    /// Retain expired entries until the history layer has observed their outcome.
    pub fn restore_for_history(&self, path: &Path) -> Result<(), String> {
        self.restore_inner(path, true)
    }

    fn restore_inner(&self, path: &Path, service: bool) -> Result<(), String> {
        use std::io::Read as _;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("Cannot read simulated jobs. Check the private data folder and restore a valid backup.".into()),
        };
        let mut bytes = Vec::new();
        file.take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read simulated jobs. Check the private data folder and restore a valid backup.")?;
        self.restore_bytes(path, &bytes, service)
    }

    fn restore_bytes(&self, path: &Path, bytes: &[u8], service: bool) -> Result<(), String> {
        if bytes.len() > 16 << 20 {
            return Err("Simulated job storage is too big.".into());
        }
        let mut jobs: BTreeMap<String, Running> = serde_json::from_slice(bytes).map_err(|_| {
            "Cannot read simulated jobs. Remove the simulation state file to reset it."
        })?;
        if jobs.len() > 5000 {
            return Err("Too many simulated jobs.".into());
        }
        jobs.retain(|id, r| {
            let expired =
                !service && self.clock.now().saturating_sub(r.created) > Duration::from_secs(3600);
            if expired {
                remove_job_files(path, id);
            }
            !expired && self.printers.iter().any(|p| p.id == r.job.printer)
        });
        *self.jobs.lock().map_err(|_| "Simulation is unavailable.")? = jobs;
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.save_inner(path, false)
    }

    fn save_inner(&self, path: &Path, service: bool) -> Result<(), String> {
        let mut jobs = self.jobs().map_err(|error| error.to_string())?;
        jobs.retain(|id, r| {
            // The service expires jobs itself: only it knows which are queued or share files.
            let keep = service
                || matches!(r.job.state, JobState::Printing | JobState::Paused)
                || self.clock.now().saturating_sub(r.created) <= Duration::from_secs(3600);
            if !keep {
                remove_job_files(path, id);
            }
            keep
        });
        let bytes = serde_json::to_vec(&*jobs).map_err(|_| "Cannot save simulated jobs.")?;
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, bytes).map_err(|_| "Cannot save simulated jobs.")?;
        std::fs::rename(temporary, path).map_err(|_| "Cannot save simulated jobs.".into())
    }

    fn jobs(&self) -> Result<MutexGuard<'_, BTreeMap<String, Running>>, Error> {
        let mut jobs = self.jobs.lock().map_err(|_| Error::Unavailable)?;
        for running in jobs.values_mut() {
            let elapsed = running.elapsed.saturating_add(
                running
                    .since
                    .map(|since| self.clock.now().saturating_sub(since))
                    .unwrap_or_default(),
            );
            if matches!(running.job.state, JobState::Printing | JobState::Paused) {
                let seconds = running.job.estimate.seconds.unwrap_or(1).max(1);
                running.job.progress =
                    Some((elapsed.as_secs_f64() / seconds as f64).clamp(0.0, 1.0));
                running.job.seconds_left = Some(seconds.saturating_sub(elapsed.as_secs()));
                let fail_after = self
                    .printers
                    .iter()
                    .find(|p| p.id == running.job.printer)
                    .and_then(|p| p.fail_after_seconds)
                    .filter(|after| *after < seconds);
                if fail_after.is_some_and(|after| elapsed >= Duration::from_secs(after)) {
                    running.job.state = JobState::Failed;
                    running.job.seconds_left = None;
                    running.job.detail = Some("The simulated printer failed the job.".into());
                    running.since = None;
                } else if elapsed >= Duration::from_secs(seconds) {
                    running.job.state = JobState::Done;
                    running.since = None;
                }
            }
        }
        Ok(jobs)
    }

    #[cfg(test)]
    pub(crate) fn history_finish(&self, id: &str, outcome: JobState) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if let Some(running) = jobs.get_mut(id) {
                running.job.state = outcome;
                running.since = None;
            }
        }
    }

    fn change(&self, printer: &str, pause: bool) -> Result<Job, Error> {
        if !self.printers.iter().any(|p| p.id == printer) {
            return Err(Error::NotFound);
        }
        if self.offline(printer) {
            return Err(Error::Unavailable);
        }
        if self.external(printer).is_some() {
            return Err(Error::NotSent(
                "Print did not start this job, so it cannot pause or resume it. Use Stop.".into(),
            ));
        }
        self.scripted(printer, if pause { "pause" } else { "resume" })?;
        let mut jobs = self.jobs()?;
        let running = jobs
            .values_mut()
            .find(|r| {
                r.job.printer == printer
                    && matches!(r.job.state, JobState::Printing | JobState::Paused)
            })
            .ok_or_else(|| {
                Error::NotSent(
                    "The printer has no active job. Read fresh status before another action."
                        .into(),
                )
            })?;
        let expected = if pause {
            JobState::Printing
        } else {
            JobState::Paused
        };
        if running.job.state != expected {
            return Err(Error::NotSent(
                "The job is already in that state. Read fresh status before another action.".into(),
            ));
        }
        if pause && self.config(printer).is_some_and(|p| p.pause_uncertain) {
            return Err(Error::Failed(
                "The simulated pause outcome is uncertain. Read fresh status before another action."
                    .into(),
            ));
        }
        if pause {
            if let Some(since) = running.since.take() {
                running.elapsed = running
                    .elapsed
                    .saturating_add(self.clock.now().saturating_sub(since));
            }
            running.job.state = JobState::Paused;
        } else {
            running.since = Some(self.clock.now());
            running.job.state = JobState::Printing;
        }
        Ok(running.job.clone())
    }
}

impl Backend for Simulated {
    fn statistics_slicer(&self, printer: &str) -> Option<String> {
        self.slicers.get(printer).map(|s| s.statistics_kind())
    }
    fn cost_settings(&self, printer: &str) -> Option<crate::cost::Settings> {
        self.costs.get(printer).cloned()
    }
    fn plate_slicer(
        &self,
        printer: &str,
    ) -> Option<(crate::slicer::Config, crate::config::Printer)> {
        Some((
            self.slicers.get(printer)?.plate_config(),
            self.printers.iter().find(|p| p.id == printer)?.clone(),
        ))
    }
    fn plate_bed(&self, printer: &str) -> Result<crate::plates::Bed, Error> {
        crate::plates::Bed::of(
            self.printers
                .iter()
                .find(|p| p.id == printer)
                .ok_or(Error::NotFound)?,
        )
        .map_err(Error::Refused)
    }
    fn queue_setup(&self, printer: &str) -> Option<String> {
        self.slicers.get(printer)?.setup()
    }
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        let p = self.printers.iter().find(|p| p.id == printer)?;
        Some((
            p.kind.clone().unwrap_or_else(|| "simulated".into()),
            Options {
                slot_map: None,
                printer_profile: p.printer_profile.clone(),
                print_profile: p.print_profile.clone(),
                filament_profile: p.filament_profile.clone(),
                name: None,
                plate: None,
            },
        ))
    }

    fn check_action(&self, printer: &str, action: &str) -> Result<(), Error> {
        if self.offline(printer) {
            return Err(Error::Unavailable);
        }
        if self.controls(printer).contains(&action) {
            Ok(())
        } else {
            Err(Error::NotSent(format!(
                "This printer does not support {action}. Choose a supported control."
            )))
        }
    }

    fn check_control(&self, printer: &str) -> Result<(), Error> {
        if self.offline(printer) {
            Err(Error::Unavailable)
        } else {
            Ok(())
        }
    }

    /// A bed sensor reports a clear bed only while the printer is idle and healthy.
    fn bed_ready(&self, printer: &str, _detail: Option<&str>) -> bool {
        let Some(config) = self.config(printer) else {
            return false;
        };
        if !config.bed_sensor
            || config.offline
            || config.fault.is_some()
            || self.external(printer).is_some()
        {
            return false;
        }
        self.jobs().is_ok_and(|jobs| {
            !jobs.values().any(|r| {
                r.job.printer == printer
                    && matches!(r.job.state, JobState::Printing | JobState::Paused)
            })
        })
    }

    fn restore_jobs<'a>(&'a self, path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async move {
            // Off the service's threads: a disk that stops answering must not hold up Stop.
            match crate::safety::read_state(path).await {
                Ok(bytes) => self.restore_bytes(path, &bytes, true).map_err(Error::Failed),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) if crate::safety::is_slow(&err) => {
                    Err(Error::Failed(crate::safety::SLOW_READ.into()))
                }
                Err(_) => Err(Error::Failed("Cannot read simulated jobs. Check the private data folder and restore a valid backup.".into())),
            }
        })
    }
    fn persist_jobs<'a>(&'a self, path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async move { self.save_inner(path, true).map_err(Error::Failed) })
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async {
            let jobs = self.jobs()?;
            Ok(self
                .printers
                .iter()
                .map(|p| {
                    let active = jobs
                        .values()
                        .find(|r| {
                            r.job.printer == p.id
                                && matches!(r.job.state, JobState::Printing | JobState::Paused)
                        })
                        .map(|r| &r.job);
                    let mut printer = Printer {
                        controls: self.controls(&p.id).into_iter().map(String::from).collect(),
                        detail: None,
                        needs_clearing: None,
                        needs_clearing_reason: None,
                        id: p.id.clone(),
                        name: p.name.clone(),
                        model: p.model.clone(),
                        state: match active.map(|j| j.state) {
                            Some(JobState::Printing) => PrinterState::Printing,
                            Some(JobState::Paused) => PrinterState::Paused,
                            _ => PrinterState::Idle,
                        },
                        camera: p.camera_url.is_some(),
                        job_path: None,
                        job_id: active.map(|j| j.id.clone()),
                        job_name: active.map(|j| j.name.clone()),
                        progress: active.and_then(|j| j.progress),
                        seconds_left: active.and_then(|j| j.seconds_left),
                        nozzle_temperature: active.map(|_| 210.0),
                        slots: Vec::new(),
                        bed_temperature: active.map(|_| 60.0),
                    };
                    if p.offline {
                        printer.state = PrinterState::Offline;
                        printer.detail = Some("The simulated printer is offline.".into());
                        printer.job_id = None;
                        printer.job_name = None;
                        printer.progress = None;
                        printer.seconds_left = None;
                        printer.nozzle_temperature = None;
                        printer.bed_temperature = None;
                    } else if let Some(name) = self.external(&p.id) {
                        printer.state = PrinterState::Printing;
                        printer.job_id = Some(EXTERNAL_ID.into());
                        printer.job_name = Some(name.into());
                        printer.nozzle_temperature = Some(210.0);
                        printer.bed_temperature = Some(60.0);
                    } else if let Some(fault) = p.fault.as_deref() {
                        let (state, detail) = if fault == "error" {
                            (
                                PrinterState::Error,
                                "The simulated printer reports an error.",
                            )
                        } else {
                            (
                                PrinterState::Attention,
                                "The simulated printer needs attention.",
                            )
                        };
                        printer.state = state;
                        printer.detail = Some(detail.into());
                    }
                    printer
                })
                .collect())
        })
    }

    fn check_bgcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        crate::sliced::check_bgcode(self.config(printer).ok_or(Error::NotFound)?, options)
    }
    fn check_gcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        crate::sliced::check_gcode(self.config(printer).ok_or(Error::NotFound)?, options)
    }

    fn check_sliced<'a>(
        &'a self,
        files: &'a str,
        file: &'a Path,
        _source: &'a str,
        printer: &'a str,
        options: &'a Options,
        fresh: bool,
    ) -> Reply<'a, ()> {
        Box::pin(async move {
            if self.offline(printer) {
                return Err(Error::Unavailable);
            }
            let config = self.config(printer).ok_or(Error::NotFound)?;
            if let Some(answer) = self.fits.known(files, printer, "").filter(|_| !fresh) {
                return answer.map_err(Error::Refused);
            }
            let result = crate::sliced_fit::check(file, options, config, |_, _| Ok(())).await;
            self.fits.keep(files, printer, "", result)
        })
    }
    fn sliced_fit(&self, files: &str, printer: &str) -> Option<Result<(), String>> {
        self.fits.last(files, printer)
    }

    fn check_stl(&self, printer: &str, options: &Options) -> Result<(), Error> {
        if self.sliced_only.contains(printer) {
            return Err(crate::sliced::needs_slicer());
        }
        if self.slicers.is_empty() {
            return Err(crate::backend::stl_needs_slicing());
        }
        let profile = self.config(printer).ok_or(Error::NotFound)?;
        self.slicers
            .get(printer)
            .ok_or(Error::NotFound)?
            .check_stl(profile, options)
            .map_err(Error::Refused)
    }

    fn prepare<'a>(
        &'a self,
        job_id: &'a str,
        input: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async move {
            options.validate().map_err(Error::Refused)?;
            if self.offline(printer) {
                return Err(Error::Unavailable);
            }
            let profile = self
                .printers
                .iter()
                .find(|p| p.id == printer)
                .ok_or(Error::NotFound)?;
            if ModelKind::from_name(input) == Some(ModelKind::Stl) {
                self.check_stl(printer, &options)?;
            }
            let sliced = crate::sliced::read(input, profile, &options).await?;
            let mut estimate = if let Some(mut sliced) = sliced {
                let mut bytes = crate::safety::file_bytes(input).await?;
                let mut _turn = None;
                if ModelKind::from_name(input) == Some(ModelKind::Bgcode) {
                    (bytes, _turn) = crate::upload::binary_text(bytes).await?;
                }
                let three_mf = ModelKind::from_name(input) == Some(ModelKind::ThreeMf);
                crate::sliced_model::check_file(
                    profile,
                    &bytes,
                    three_mf.then_some(sliced.plate),
                    &mut sliced.estimate,
                )
                .await?;
                sliced.estimate
            } else if self.sliced_only.contains(printer) {
                return Err(crate::sliced::needs_slicer());
            } else if let Some(slicer) = self.slicers.get(printer) {
                if slicer.setup().is_some()
                    && (options.printer_profile.is_some()
                        || options.print_profile.is_some()
                        || options.filament_profile.is_some())
                {
                    return Err(Error::Refused(crate::slicer::CURA_NAMES.into()));
                }
                let mut fresh = slicer
                    .prepare(input, profile, &options, crate::slicer::OutputKind::Gcode)
                    .await
                    .map_err(Error::Failed)?;
                if profile.build_volume.is_some() {
                    let bytes = crate::safety::file_bytes(&fresh.path).await?;
                    crate::sliced_model::check_file(profile, &bytes, None, &mut fresh.estimate)
                        .await?;
                }
                fresh.estimate
            } else {
                let size = tokio::fs::metadata(input)
                    .await
                    .map_err(|_| Error::Failed("Cannot read the 3MF file.".into()))?
                    .len();
                Estimate {
                    usually_seconds: None,
                    filaments: Vec::new(),
                    spools: Vec::new(),
                    cost_filaments: Vec::new(),
                    cost: None,
                    seconds: Some(60 + size / 1024),
                    filament_mm: Some(size as f64 / 10.0),
                    filament_g: Some(size as f64 / 1000.0),
                    layers: Some(1 + size / 4096),
                    note: None,
                    parts: None,
                    brim_width: None,
                    brim_width_source: None,
                    sliced: false,
                    preview: None,
                }
            };
            crate::plates::annotate(input, &mut estimate).await;
            let bytes = crate::safety::file_bytes(input).await?;
            crate::slots::check_file_map(&bytes, options.slot_map.as_deref())?;
            let explicit = options
                .slot_map
                .as_deref()
                .map(crate::slots::parse_map)
                .transpose()
                .map_err(Error::Refused)?
                .unwrap_or_default();
            crate::slots::append_review(
                &mut estimate,
                &bytes,
                &[],
                &explicit,
                options.slot_map.as_deref(),
            );
            let mut jobs = self.jobs()?;
            if jobs.contains_key(job_id) {
                return Err(Error::Refused("This job id is already in use.".into()));
            }
            if jobs.len() >= 5000 {
                return Err(Error::Refused(
                    "Too many saved jobs. Wait for jobs to expire.".into(),
                ));
            }
            let job = Job {
                detail: None,
                id: job_id.into(),
                printer: printer.into(),
                name: options.name.unwrap_or_else(|| {
                    input
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                }),
                state: JobState::Ready,
                estimate: estimate.clone(),
                progress: Some(0.0),
                seconds_left: estimate.seconds,
            };
            jobs.insert(
                job_id.into(),
                Running {
                    job,
                    created: self.clock.now(),
                    elapsed: Duration::ZERO,
                    since: None,
                },
            );
            Ok(estimate)
        })
    }

    fn copy_job<'a>(&'a self, job: &'a str, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            let mut jobs = self.jobs()?;
            let source = jobs.get(job).ok_or(Error::NotFound)?.job.clone();
            if source.state != JobState::Ready {
                return Err(Error::Refused(
                    "Only a job that was never started can be copied. Prepare a new job.".into(),
                ));
            }
            if ids.iter().any(|id| jobs.contains_key(id)) {
                return Err(Error::Refused("This job id is already in use.".into()));
            }
            if jobs.len().saturating_add(ids.len()) > 5000 {
                return Err(Error::Refused(
                    "Too many saved jobs. Wait for jobs to expire.".into(),
                ));
            }
            let created = self.clock.now();
            for id in ids {
                jobs.insert(
                    id.clone(),
                    Running {
                        job: Job {
                            id: id.clone(),
                            ..source.clone()
                        },
                        created,
                        elapsed: Duration::ZERO,
                        since: None,
                    },
                );
            }
            Ok(())
        })
    }

    fn start<'a>(&'a self, job: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let mut jobs = self.jobs()?;
            let target = jobs.get(job).ok_or(Error::NotFound)?;
            if target.job.state != JobState::Ready {
                return Err(Error::Refused(
                    "This job is not ready to start. Prepare and review a new job.".into(),
                ));
            }
            self.refuse_start(&target.job.printer)?;
            self.scripted(&target.job.printer, "start")?;
            if jobs.values().any(|r| {
                r.job.printer == target.job.printer
                    && matches!(r.job.state, JobState::Printing | JobState::Paused)
            }) {
                return Err(Error::Busy);
            }
            let target = jobs.get_mut(job).ok_or(Error::NotFound)?;
            target.since = Some(self.clock.now());
            target.job.state = JobState::Printing;
            Ok(target.job.clone())
        })
    }

    fn cancel<'a>(&'a self, job: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let mut jobs = self.jobs()?;
            let target = jobs.get_mut(job).ok_or(Error::NotFound)?;
            if self.offline(&target.job.printer) {
                return Err(Error::Unavailable);
            }
            self.scripted(&target.job.printer, "cancel")?;
            if !matches!(
                target.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            ) {
                return Err(Error::NotSent(
                    "This job has already ended. Read fresh status before another action.".into(),
                ));
            }
            target.job.state = JobState::Cancelled;
            target.since = None;
            target.job.seconds_left = None;
            Ok(target.job.clone())
        })
    }
    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        _path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move {
            if self.offline(printer) {
                return Err(Error::Unavailable);
            }
            self.scripted(printer, "stop")?;
            if let Some(external) = self.external(printer) {
                if identity != EXTERNAL_ID || name != external {
                    return Err(Error::NotSent(
                        "The live job changed. Read fresh status and confirm Stop again.".into(),
                    ));
                }
                self.ended_external
                    .lock()
                    .map_err(|_| Error::Unavailable)?
                    .insert(printer.into());
            } else {
                let mut jobs = self.jobs()?;
                let target = jobs
                    .values_mut()
                    .find(|r| {
                        r.job.printer == printer
                            && matches!(r.job.state, JobState::Printing | JobState::Paused)
                    })
                    .filter(|r| r.job.id == identity && r.job.name == name)
                    .ok_or_else(|| {
                        Error::NotSent(
                            "The live job changed. Read fresh status and confirm Stop again."
                                .into(),
                        )
                    })?;
                target.job.state = JobState::Cancelled;
                target.since = None;
                target.job.seconds_left = None;
            }
            self.printers()
                .await?
                .into_iter()
                .find(|p| p.id == printer)
                .ok_or(Error::NotFound)
        })
    }
    fn pause<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(async move { self.change(printer, true) })
    }
    fn resume<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(async move { self.change(printer, false) })
    }
    fn job_summaries<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, JobSummary>> {
        Box::pin(async move {
            let jobs = self.jobs()?;
            Ok(ids
                .iter()
                .filter_map(|id| Some(((*id).to_owned(), (&jobs.get(*id)?.job).into())))
                .collect())
        })
    }
    fn waiting_jobs<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, Job>> {
        Box::pin(async move {
            let jobs = self.jobs()?;
            Ok(ids
                .iter()
                .filter_map(|id| Some(((*id).to_owned(), jobs.get(*id)?.job.clone())))
                .filter(|(_, job)| job.state == JobState::Ready)
                .collect())
        })
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> Reply<'a, String> {
        Box::pin(async move {
            self.jobs()?
                .get(id)
                .map(|r| r.job.printer.clone())
                .ok_or(Error::NotFound)
        })
    }
    fn tracked_job(&self, live: &Printer) -> Option<String> {
        let id = live.job_id.as_ref()?;
        self.jobs().ok()?.contains_key(id).then(|| id.clone())
    }
    fn job<'a>(&'a self, job_id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            self.jobs()?
                .get(job_id)
                .map(|r| r.job.clone())
                .ok_or(Error::NotFound)
        })
    }
    fn forget<'a>(&'a self, job_id: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            self.jobs()?.remove(job_id);
            Ok(())
        })
    }
}

fn remove_job_files(path: &Path, id: &str) {
    let Some(root) = path.parent() else { return };
    if let Ok(dir) = crate::job_dir(root, id) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
pub(crate) mod coverage_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    pub(crate) fn backend() -> Simulated {
        let config = toml::from_str(
            "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\n",
        )
        .unwrap();
        Simulated::new(config, Arc::new(SystemClock::default())).unwrap()
    }

    pub(super) fn running(printer: &str, created: Duration) -> Running {
        Running {
            job: Job {
                id: "job".into(),
                printer: printer.into(),
                name: "Part".into(),
                state: JobState::Ready,
                estimate: Estimate {
                    usually_seconds: None,
                    filaments: Vec::new(),
                    spools: Vec::new(),
                    cost_filaments: Vec::new(),
                    cost: None,
                    seconds: Some(60),
                    filament_mm: None,
                    filament_g: None,
                    layers: None,
                    note: None,
                    parts: None,
                    brim_width: None,
                    brim_width_source: None,
                    sliced: false,
                    preview: None,
                },
                progress: Some(0.0),
                seconds_left: Some(60),
                detail: None,
            },
            created,
            elapsed: Duration::ZERO,
            since: None,
        }
    }

    #[test]
    fn snapshot_limits_errors_and_unknown_printers() {
        let backend = backend();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        backend.restore(&path).unwrap();
        std::fs::write(&path, b"invalid").unwrap();
        assert_eq!(
            backend.restore(&path).unwrap_err(),
            "Cannot read simulated jobs. Remove the simulation state file to reset it."
        );
        std::fs::write(&path, vec![b' '; (16 << 20) + 1]).unwrap();
        assert_eq!(
            backend.restore(&path).unwrap_err(),
            "Simulated job storage is too big."
        );
        let jobs: BTreeMap<_, _> = (0..5001)
            .map(|i| (i.to_string(), running("demo", Duration::ZERO)))
            .collect();
        std::fs::write(&path, serde_json::to_vec(&jobs).unwrap()).unwrap();
        assert_eq!(
            backend.restore(&path).unwrap_err(),
            "Too many simulated jobs."
        );
        let jobs = BTreeMap::from([("job", running("removed", Duration::ZERO))]);
        std::fs::write(&path, serde_json::to_vec(&jobs).unwrap()).unwrap();
        backend.restore_for_history(&path).unwrap();
        assert!(backend.jobs().unwrap().is_empty());
        assert_eq!(
            backend.save(&dir.path().join("missing/state")).unwrap_err(),
            "Cannot save simulated jobs."
        );
    }

    #[test]
    fn snapshots_expire_history_and_remove_job_files() {
        struct Later;
        impl Clock for Later {
            fn now(&self) -> Duration {
                Duration::from_secs(3602)
            }
        }
        let mut backend = backend();
        backend.clock = Arc::new(Later);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let jobs = BTreeMap::from([("job", running("demo", Duration::ZERO))]);
        std::fs::write(&path, serde_json::to_vec(&jobs).unwrap()).unwrap();
        backend.restore_for_history(&path).unwrap();
        assert_eq!(backend.jobs().unwrap().len(), 1);
        backend.save(&path).unwrap();
        assert!(backend.jobs().unwrap().is_empty());
        std::fs::write(&path, serde_json::to_vec(&jobs).unwrap()).unwrap();
        backend.restore(&path).unwrap();
        assert!(backend.jobs().unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            serde_json::to_string(&jobs).unwrap()
        );
    }

    #[tokio::test]
    async fn saved_job_caps_and_terminal_refusals() {
        let backend = backend();
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("part.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        backend
            .prepare("job", &input, "demo", Options::default())
            .await
            .unwrap();
        assert_eq!(
            backend
                .prepare("job", &input, "demo", Options::default())
                .await
                .unwrap_err()
                .to_string(),
            "This job id is already in use."
        );
        {
            let mut jobs = backend.jobs.lock().unwrap();
            for i in 0..4999 {
                jobs.insert(format!("extra-{i}"), running("demo", Duration::ZERO));
            }
        }
        assert_eq!(
            backend
                .prepare("overflow", &input, "demo", Options::default())
                .await
                .unwrap_err()
                .to_string(),
            "Too many saved jobs. Wait for jobs to expire."
        );
        backend.cancel("job").await.unwrap();
        assert_eq!(
            backend.cancel("job").await.unwrap_err().to_string(),
            "This job has already ended. Read fresh status before another action."
        );
        assert_eq!(
            backend.start("job").await.unwrap_err().to_string(),
            "This job is not ready to start. Prepare and review a new job."
        );
        assert_eq!(
            backend.pause("demo").await.unwrap_err().to_string(),
            "The printer has no active job. Read fresh status before another action."
        );
        assert!(matches!(
            backend.pause("missing").await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            backend.job_printer("missing").await,
            Err(Error::NotFound)
        ));
        assert_eq!(backend.job_printer("job").await.unwrap(), "demo");
        backend.forget("job").await.unwrap();
        assert!(matches!(backend.job("job").await, Err(Error::NotFound)));
    }
}

#[cfg(test)]
mod listed_controls {
    #![allow(clippy::unwrap_used)]
    use super::coverage_tests::{backend, running};
    use super::*;
    #[tokio::test]
    async fn missing_input_does_not_create_a_job() {
        let b = backend();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            b.prepare(
                "missing",
                &dir.path().join("absent.3mf"),
                "demo",
                Options::default()
            )
            .await
            .unwrap_err()
            .to_string(),
            "Cannot read the 3MF file."
        );
        assert!(b.jobs().unwrap().is_empty());
        // Windows reports a path under a regular file as missing, which restores nothing.
        #[cfg(unix)]
        {
            let file = dir.path().join("not-a-directory");
            std::fs::write(&file, b"synthetic").unwrap();
            assert_eq!(
                b.restore(&file.join("state.json")).unwrap_err(),
                "Cannot read simulated jobs. Check the private data folder and restore a valid backup."
            );
        }
        b.history_finish("absent", JobState::Done);
        assert!(b.jobs().unwrap().is_empty());
    }

    #[tokio::test]
    async fn controls_refuse_offline_external_and_duplicate_states() {
        let mut b = backend();
        b.printers.first_mut().unwrap().offline = true;
        assert!(matches!(b.refuse_start("demo"), Err(Error::Unavailable)));
        assert!(matches!(b.change("demo", true), Err(Error::Unavailable)));
        assert!(matches!(b.check_control("demo"), Err(Error::Unavailable)));
        assert!(matches!(
            b.stop("demo", "external", "Part", None).await,
            Err(Error::Unavailable)
        ));
        b.jobs
            .lock()
            .unwrap()
            .insert("job".into(), running("demo", Duration::ZERO));
        assert!(matches!(b.cancel("job").await, Err(Error::Unavailable)));
        b.printers.first_mut().unwrap().offline = false;
        assert!(b.check_control("demo").is_ok());
        assert!(!b.bed_ready("missing", None));
        assert_eq!(
            b.check_action("demo", "invented").unwrap_err().to_string(),
            "This printer does not support invented. Choose a supported control."
        );
        b.printers.first_mut().unwrap().external_job = Some("Part".into());
        assert!(matches!(b.refuse_start("demo"), Err(Error::Busy)));
        assert_eq!(
            b.change("demo", true).unwrap_err().to_string(),
            "Print did not start this job, so it cannot pause or resume it. Use Stop."
        );
        assert_eq!(
            b.stop("demo", "stale", "Part", None)
                .await
                .unwrap_err()
                .to_string(),
            "The live job changed. Read fresh status and confirm Stop again."
        );
        b.printers.first_mut().unwrap().external_job = None;
        b.jobs.lock().unwrap().get_mut("job").unwrap().job.state = JobState::Paused;
        assert_eq!(
            b.change("demo", true).unwrap_err().to_string(),
            "The job is already in that state. Read fresh status before another action."
        );
        assert_eq!(b.change("demo", false).unwrap().state, JobState::Printing);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            b.restore(dir.path()).unwrap_err(),
            "Cannot read simulated jobs. Check the private data folder and restore a valid backup."
        );
    }
    #[tokio::test]
    async fn restart_saved_simulation_live_state_matrix() {
        // Simulation has no upload, attempt, remote Start or cancelling checkpoint:
        // those transitions are synchronous. Its persisted boundaries are Ready and Printing.
        for active in [false, true] {
            for live in ["ours", "other", "idle", "offline"] {
                let first = backend();
                let mut record = running("demo", Duration::ZERO);
                if active {
                    record.job.state = JobState::Printing;
                    record.since = Some(Duration::ZERO);
                }
                first.jobs.lock().unwrap().insert("job".into(), record);
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("jobs.json");
                first.save(&path).unwrap();
                let mut restored = backend();
                if live == "other" {
                    restored.printers.first_mut().unwrap().external_job = Some("External".into());
                } else if live == "offline" {
                    restored.printers.first_mut().unwrap().offline = true;
                }
                restored.restore_jobs(&path).await.unwrap();
                assert_eq!(
                    restored.job("job").await.unwrap().state,
                    if active {
                        JobState::Printing
                    } else {
                        JobState::Ready
                    }
                );
                let printer = restored.printer("demo").await.unwrap();
                if live == "offline" {
                    assert!(restored.cancel("job").await.is_err());
                } else if live == "other" || active {
                    let identity = printer.job_id.as_deref().unwrap();
                    if live == "other" {
                        assert_eq!(identity, "external");
                    }
                    restored
                        .stop("demo", identity, printer.job_name.as_deref().unwrap(), None)
                        .await
                        .unwrap();
                    assert_ne!(
                        restored.printer("demo").await.unwrap().job_id.as_deref(),
                        Some("external")
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod damage_regressions {
    use super::*;
    #[test]
    fn damaged_jobs_state_fails_closed() {
        for bytes in [b"{".to_vec(), b"false".to_vec(), Vec::new()] {
            assert!(serde_json::from_slice::<BTreeMap<String, Running>>(&bytes).is_err());
        }
        let valid = serde_json::json!({"one":{"job":{"id":"one","printer":"one","name":"job","state":"ready","estimate":{}},"created":{"secs":0,"nanos":0},"elapsed":{"secs":0,"nanos":0},"since":null}});
        assert!(serde_json::from_value::<BTreeMap<String, Running>>(valid).is_ok());
        for wrong_type in [false, true] {
            let mut value = serde_json::json!({"job":{"job":{"id":"one","printer":"one","name":"job","state":"ready","estimate":{}},"created":{"secs":0,"nanos":0},"elapsed":{"secs":0,"nanos":0},"since":null}});
            assert!(serde_json::from_value::<BTreeMap<String, Running>>(value.clone()).is_ok());
            if wrong_type {
                value["job"]["created"] = serde_json::json!(false);
            } else {
                value["job"]["future"] = serde_json::json!(true);
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            assert_eq!(
                serde_json::from_slice::<BTreeMap<String, Running>>(&bytes).is_err(),
                wrong_type
            );
        }
    }
}

#[cfg(test)]
mod damaged_jobs_disk_tests {
    use super::*;
    #[test]
    fn damaged_jobs_restore_preserves_file() {
        let backend = coverage_tests::backend();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.json");
        for bytes in [b"".as_slice(), b"{", b"{\"job\":false}"] {
            std::fs::write(&path, bytes).unwrap();
            let message = backend.restore_for_history(&path).unwrap_err();
            assert!(message.contains("state file"));
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        let folder = dir.path().join("directory");
        std::fs::create_dir(&folder).unwrap();
        assert!(backend
            .restore_for_history(&folder)
            .unwrap_err()
            .contains("restore a valid backup"));
        assert!(folder.is_dir());
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    fn backend(external: bool) -> Simulated {
        let mut text = "[backend]\nkind='simulated'\n[[printers]]\nid='one'\nname='Synthetic'\nmodel='Synthetic'\n".to_owned();
        if external {
            text.push_str("external_job='External'\n");
        }
        Simulated::new(
            toml::from_str(&text).unwrap(),
            Arc::new(SystemClock::default()),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn local_refusals_leave_synthetic_printer_unchanged() {
        for external in [false, true] {
            let backend = backend(external);
            let before = serde_json::to_value(backend.printers().await.unwrap()).unwrap();
            assert!(matches!(backend.pause("one").await, Err(Error::NotSent(_))));
            assert!(matches!(
                backend.resume("one").await,
                Err(Error::NotSent(_))
            ));
            assert!(matches!(
                backend.stop("one", "stale", "stale", None).await,
                Err(Error::NotSent(_))
            ));
            assert!(matches!(
                backend.check_action("one", "unsupported"),
                Err(Error::NotSent(_))
            ));
            assert_eq!(
                serde_json::to_value(backend.printers().await.unwrap()).unwrap(),
                before
            );
            assert!(backend.jobs().unwrap().is_empty());
            assert!(backend.ended_external.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn ended_cancel_and_repeated_transitions_leave_job_unchanged() {
        let backend = backend(false);
        backend.jobs().unwrap().insert(
            "job".into(),
            Running {
                job: Job {
                    detail: None,
                    id: "job".into(),
                    printer: "one".into(),
                    name: "Synthetic".into(),
                    state: JobState::Paused,
                    estimate: Estimate::default(),
                    progress: None,
                    seconds_left: None,
                },
                created: Duration::ZERO,
                elapsed: Duration::ZERO,
                since: None,
            },
        );
        assert!(matches!(backend.pause("one").await, Err(Error::NotSent(_))));
        assert_eq!(
            backend.jobs().unwrap().get("job").unwrap().job.state,
            JobState::Paused
        );
        backend.resume("one").await.unwrap();
        assert!(matches!(
            backend.resume("one").await,
            Err(Error::NotSent(_))
        ));
        backend.cancel("job").await.unwrap();
        assert!(matches!(
            backend.cancel("job").await,
            Err(Error::NotSent(_))
        ));
        assert_eq!(
            backend.jobs().unwrap().get("job").unwrap().job.state,
            JobState::Cancelled
        );
    }
}
