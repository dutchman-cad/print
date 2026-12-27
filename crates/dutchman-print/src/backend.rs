//! The asynchronous seam implemented by print backends.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::{Deserialize, Serialize};

pub type Reply<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Printer or job not found. Check its id.")]
    NotFound,
    #[error("The printer is busy. Wait for its current job to finish.")]
    Busy,
    #[error("{0}")]
    Refused(String),
    /// The action was refused before anything was sent to the printer.
    #[error("{0}")]
    NotSent(String),
    #[error("The backend is unavailable or offline. Try again later.")]
    Unavailable,
    /// The action was refused before anything went to the printer.
    #[error("Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space.")]
    NotSaved,
    #[error("Printer authentication failed. Check its configured credentials.")]
    Authentication,
    #[error("{0}")]
    Failed(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrinterState {
    Idle,
    Printing,
    Paused,
    Attention,
    Busy,
    Error,
    Offline,
}

impl std::fmt::Display for PrinterState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Idle => "idle",
            Self::Printing => "printing",
            Self::Paused => "paused",
            Self::Attention => "attention",
            Self::Busy => "busy",
            Self::Error => "error",
            Self::Offline => "offline",
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Ready,
    Printing,
    Paused,
    Done,
    Ended,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Printer {
    /// Only written when a camera is configured, so other reports stay as they were.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub camera: bool,
    #[serde(default)]
    pub slots: Vec<crate::slots::Slot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_path: Option<String>,
    pub id: String,
    pub name: String,
    pub model: String,
    pub state: PrinterState,
    pub controls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_clearing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_clearing_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nozzle_temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bed_temperature: Option<f64>,
}
impl Printer {
    /// Whether Stop can name a job that may still be running. A printer can be busy or in
    /// error with a live job, but some keep the last job's identity after it ended.
    pub(crate) fn has_live_job(&self) -> bool {
        let ended = || {
            // Bambu and Elegoo end states, Elegoo activities that are not a print, and a
            // Duet emergency stop.
            matches!(
                self.detail.as_deref().and_then(|d| d.split("; ").next()),
                Some(
                    "IDLE"
                        | "FINISH"
                        | "FAILED"
                        | "STOPPED"
                        | "COMPLETED"
                        | "FILE_TRANSFERRING"
                        | "EXPOSURE_TESTING"
                        | "DEVICES_TESTING"
                        | "halted"
                )
            )
        };
        // Moonraker keeps the last execution's id after it ended in error.
        let over = || {
            self.detail
                .as_deref()
                .is_some_and(|d| d.split("; ").any(|part| part == JOB_ENDED))
        };
        self.job_id.is_some()
            && self.not_a_print().is_none()
            && match self.state {
                PrinterState::Printing | PrinterState::Paused | PrinterState::Attention => true,
                // PrusaLink ERROR stays here: the job may still be held by the printer, and
                // Stop names it by its id, so it cannot reach another job.
                PrinterState::Busy | PrinterState::Error => !ended() && !over(),
                PrinterState::Idle | PrinterState::Offline => false,
            }
    }
    /// What the printer is doing instead, when it reports something Stop cannot act on as a
    /// print: a Duet that is already cancelling or is not running the file, or an OctoPrint
    /// file transfer.
    pub(crate) fn not_a_print(&self) -> Option<Error> {
        let busy = matches!(self.state, PrinterState::Busy | PrinterState::Error);
        Some(match self.detail.as_deref()?.split("; ").next()? {
            "cancelling" => Error::NotSent("The printer is already cancelling this print. Nothing was sent; if it does not stop, use the printer's own controls.".into()),
            "simulating" => Error::NotSent("The printer is simulating this file, not printing it. Nothing was sent; end the simulation with the printer's own controls.".into()),
            "starting" => Error::NotSent("The printer is starting up. Nothing was sent; read fresh status when it is ready, or use the printer's own controls.".into()),
            "updating" => Error::NotSent("The printer is updating its firmware. Nothing was sent; let the update finish, then read fresh status.".into()),
            "Sending file to SD"
            | "Starting to send file to SD"
            | "Transferring file to SD"
            | "Transferring file to printer"
                if busy =>
            {
                Error::NotSent("The printer is copying a file, not printing. Nothing was sent; cancel the transfer in OctoPrint if you need to.".into())
            }
            _ => return None,
        })
    }
    /// Why this printer has no job that Stop could name. Said before anything is sent.
    pub(crate) fn nothing_to_stop(&self) -> Error {
        if self.state == PrinterState::Offline {
            Error::NotSent("The printer is offline, so Print cannot read whether a job is running. Nothing was sent; stop it with the printer's own controls.".into())
        } else if let Some(reason) = self.not_a_print() {
            reason
        } else if self.state == PrinterState::Idle || self.job_id.is_some() {
            Error::NotSent("No print job is running on this printer. Nothing was sent.".into())
        } else {
            Error::NotSent("This printer does not say which job is running, if any. Nothing was sent; if it is printing, stop it with its own controls.".into())
        }
    }
}
/// Marks a status detail whose job id belongs to an execution that is over.
pub(crate) const JOB_ENDED: &str = "job ended";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Options {
    #[serde(
        default,
        deserialize_with = "crate::slots::decode_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub slot_map: Option<String>,
    pub printer_profile: Option<String>,
    pub print_profile: Option<String>,
    pub filament_profile: Option<String>,
    pub name: Option<String>,
    /// The plate of an already sliced 3MF to print, from 1. Needed when the file has several sliced plates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plate: Option<u32>,
}

/// Validates a preset name before it can reach an external slicer.
pub(crate) fn validate_profile_name(name: &str) -> Result<(), String> {
    if name.starts_with('-') {
        return Err(
            "Profile names can't start with '-'. Choose a name without a leading hyphen.".into(),
        );
    }
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err("Use plain profile names of 1–256 bytes.".into());
    }
    Ok(())
}

impl Options {
    /// Applies the same preset rules to API, CLI, and direct backend callers.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(map) = &self.slot_map {
            crate::slots::parse_map(map)?;
        }
        for name in [
            &self.printer_profile,
            &self.print_profile,
            &self.filament_profile,
        ]
        .into_iter()
        .flatten()
        {
            validate_profile_name(name)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Estimate {
    /// Advisory median-adjusted time; never replaces the slicer estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usually_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filaments: Vec<crate::spools::Filament>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spools: Vec<crate::spools::Usage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost_filaments: Vec<crate::cost::Measurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<crate::cost::Cost>,

    /// Number of model instances on a generated plate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width_source: Option<crate::plates::BrimSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_g: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<u64>,
    /// What was assumed about the file or not checked, for the person reviewing the job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The file was already sliced when Print got it, so no slicer settings apply to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sliced: bool,
    // Local paths stay in the companion; the API serves the preview separately.
    #[serde(skip)]
    pub preview: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Job {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub id: String,
    pub printer: String,
    pub name: String,
    pub state: JobState,
    pub estimate: Estimate,
    pub progress: Option<f64>,
    pub seconds_left: Option<u64>,
}

/// What a stored job says about itself, without its live state.
#[derive(Clone, Debug, PartialEq)]
pub struct JobSummary {
    pub printer: String,
    pub name: String,
    /// Estimated print time.
    pub seconds: Option<u64>,
    pub ready: bool,
}

/// Stable report order for backends supporting every machine action.
pub const ALL_CONTROLS: &[&str] = &["start", "pause", "resume", "cancel", "stop", "clear"];

pub(crate) fn stl_needs_slicing() -> Error {
    Error::Refused("STL files need a slicer. Set backend.slice = true and a slicer in the configuration, or choose a .3mf file.".into())
}

impl From<&Job> for JobSummary {
    fn from(job: &Job) -> Self {
        Self {
            printer: job.printer.clone(),
            name: job.name.clone(),
            seconds: job.estimate.seconds,
            ready: job.state == JobState::Ready,
        }
    }
}

/// Errors must be safe to show to callers, without credentials or backend addresses.
pub trait Backend: Send + Sync {
    /// Public slicer kind for statistical advice; no paths or credentials.
    fn statistics_slicer(&self, _printer: &str) -> Option<String> {
        None
    }
    fn cost_settings(&self, _printer: &str) -> Option<crate::cost::Settings> {
        None
    }

    /// Local geometry settings only; never returns credentials or opens a connection.
    fn plate_bed(&self, _printer: &str) -> Result<crate::plates::Bed, Error> {
        Err(Error::Refused("Automatic plate placement is not supported yet by this backend. Choose another backend.".into()))
    }
    /// Local slicing setup only. File reads happen later, outside machine-control locks.
    fn plate_slicer(
        &self,
        _printer: &str,
    ) -> Option<(crate::slicer::Config, crate::config::Printer)> {
        None
    }
    /// Conservative farm compatibility: backend kind and configured slicing presets.
    fn queue_profile(&self, _printer: &str) -> Option<(String, Options)> {
        None
    }
    /// Identity of a slicer setup that has no preset names, such as Cura's files. The queue
    /// matches two printers only when both this and their preset names agree.
    fn queue_setup(&self, _printer: &str) -> Option<String> {
        None
    }
    /// Whether an already sliced file that was prepared for another printer passes this one's
    /// checks too. Anything unclear is an error. Prepares nothing: a printer that is chosen gets
    /// its own preparation. `files` names the folder that holds `file`, which never changes.
    fn check_sliced<'a>(
        &'a self,
        _files: &'a str,
        _file: &'a Path,
        _source: &'a str,
        _printer: &'a str,
        _options: &'a Options,
        _fresh: bool,
    ) -> Reply<'a, ()> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    /// The last answer of `check_sliced`, without reading the file or the printer.
    fn sliced_fit(&self, _files: &str, _printer: &str) -> Option<Result<(), String>> {
        None
    }
    /// Known number of pieces in the prepared plate; reads local metadata only.
    fn result_pieces<'a>(&'a self, _id: &'a str) -> Reply<'a, Option<u32>> {
        Box::pin(async { Ok(None) })
    }
    fn printer_kind(&self, _printer: &str) -> &str {
        "simulated"
    }
    /// Supported machine actions in configuration order, independent of live state.
    fn controls(&self, _printer: &str) -> Vec<&'static str> {
        ALL_CONTROLS.to_vec()
    }
    /// Refuse unsupported actions before reading telemetry.
    fn check_action(&self, printer: &str, action: &str) -> Result<(), Error> {
        if self.controls(printer).contains(&action) {
            Ok(())
        } else {
            Err(Error::NotSent(format!(
                "This printer does not support {action}. Choose a supported control."
            )))
        }
    }
    /// Release connections without sending machine actions. Call after persisting state.
    fn shutdown(&self) -> Reply<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn restore_jobs<'a>(&'a self, _path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn persist_jobs<'a>(&'a self, _path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Validate backend-specific preconditions without sending a machine command.
    fn review_action<'a>(
        &'a self,
        _action: &'a str,
        _printer: &'a str,
        _job: Option<&'a str>,
    ) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Only PrusaLink READY is an operator's printer-side bed acknowledgement.
    fn bed_ready(&self, _printer: &str, _detail: Option<&str>) -> bool {
        false
    }
    /// Reject unavailable control before applying readiness checks.
    fn check_control(&self, _printer: &str) -> Result<(), Error> {
        Ok(())
    }

    /// Whether clear acknowledges a terminal-report latch, rather than a persistent live state.
    fn latches_terminal_reports(&self, _printer: &str) -> bool {
        false
    }
    /// Backend bookkeeping after the shared safety policy accepts bed acknowledgement.
    fn clear<'a>(&'a self, _printer: &'a str) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Return fresh telemetry; unavailable or unknown readiness must never become idle.
    fn printers(&self) -> Reply<'_, Vec<Printer>>;
    fn printer<'a>(&'a self, id: &'a str) -> Reply<'a, Printer> {
        Box::pin(async move {
            self.printers()
                .await?
                .into_iter()
                .find(|p| p.id == id)
                .ok_or(Error::NotFound)
        })
    }
    /// Whether an STL can be prepared for this printer. An STL carries no print settings, so
    /// it needs a slicer and presets for everything a 3MF project could supply.
    fn check_stl(&self, _printer: &str, _options: &Options) -> Result<(), Error> {
        Err(stl_needs_slicing())
    }
    /// Whether binary G-code (`.bgcode`) can be prepared for this printer. Only PrusaLink
    /// printers take it.
    fn check_bgcode(&self, _printer: &str, _options: &Options) -> Result<(), Error> {
        Err(Error::Refused(crate::upload::BINARY_GCODE.into()))
    }
    /// Whether text G-code that is already sliced can be prepared for this printer. Slicer
    /// presets cannot apply to it.
    fn check_gcode(&self, _printer: &str, _options: &Options) -> Result<(), Error> {
        Err(Error::Refused(
            "Files that are already sliced are not supported yet for this printer. Choose a .3mf file."
                .into(),
        ))
    }
    fn prepare<'a>(
        &'a self,
        job_id: &'a str,
        input: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate>;
    fn start<'a>(&'a self, job: &'a str) -> Reply<'a, Job>;
    fn cancel<'a>(&'a self, job: &'a str) -> Reply<'a, Job>;
    /// Stop exactly the freshly confirmed live execution, including external jobs.
    /// `_name` is empty when the printer reports no name; the identity still has to match.
    fn stop<'a>(
        &'a self,
        _printer: &'a str,
        _identity: &'a str,
        _name: &'a str,
        _path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async {
            Err(Error::NotSent(
                "Stop is not supported yet for this printer. Use the printer controls.".into(),
            ))
        })
    }
    fn pause<'a>(&'a self, printer: &'a str) -> Reply<'a, Job>;
    fn resume<'a>(&'a self, printer: &'a str) -> Reply<'a, Job>;
    /// Metadata for the prepared file, without its private local path.
    fn history_file<'a>(&'a self, _job: &'a str) -> Reply<'a, Option<(String, u64)>> {
        Box::pin(async { Ok(None) })
    }
    /// Stored facts about these jobs, by id, without reading a printer. Unknown ids are left out.
    fn job_summaries<'a>(&'a self, _ids: &'a [&'a str]) -> Reply<'a, HashMap<String, JobSummary>> {
        Box::pin(async { Ok(HashMap::new()) })
    }
    /// Those of these jobs that are prepared and were never started, by id, as stored: no
    /// printer is read. Others are left out. A back end that keeps more than a job's state, or
    /// that asks a printer for it, must answer this itself.
    fn waiting_jobs<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, Job>> {
        Box::pin(async move {
            let mut waiting = HashMap::new();
            for id in ids {
                match self.job(id).await {
                    Ok(job) if job.state == JobState::Ready => {
                        waiting.insert((*id).to_owned(), job);
                    }
                    _ => {}
                }
            }
            Ok(waiting)
        })
    }
    /// Whether this back end knows, from its own record, that it never began to start this job.
    /// Reads no printer. Without such a record the answer stays no: the job may be printing.
    fn never_started<'a>(&'a self, _job: &'a str) -> Reply<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Resolve a stored job's printer without reading machine status.
    fn job_printer<'a>(&'a self, job: &'a str) -> Reply<'a, String> {
        Box::pin(async move { Ok(self.job(job).await?.printer) })
    }
    /// The service's own job behind this live report, for its name and preview. Answers from
    /// memory without waiting, because Stop needs the printer list too.
    fn tracked_job(&self, _live: &Printer) -> Option<String> {
        None
    }
    fn job<'a>(&'a self, job_id: &'a str) -> Reply<'a, Job>;
    /// Add one ready job per id that prints the source job's prepared file, without reading a
    /// printer or slicing again. The jobs share that file. Adds a job for every id or for none.
    fn copy_job<'a>(&'a self, _job: &'a str, _ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async {
            Err(Error::Refused(
                "Several copies are not supported yet for this printer. Queue one copy at a time."
                    .into(),
            ))
        })
    }
    /// Undo `copy_job` for jobs that nobody could start yet, without waiting for a printer.
    fn drop_copies<'a>(&'a self, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            for id in ids {
                self.forget(id).await?;
            }
            Ok(())
        })
    }
    /// Release expired job state as well as its files.
    fn forget<'a>(&'a self, job_id: &'a str) -> Reply<'a, ()>;
}

#[cfg(test)]
pub(crate) mod coverage_tests {
    use super::*;
    pub struct Bare;
    impl Backend for Bare {
        fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
            (printer == "profiled").then(|| ("synthetic".into(), Options::default()))
        }
        fn printers(&self) -> Reply<'_, Vec<Printer>> {
            Box::pin(async { Ok(vec![printer()]) })
        }
        fn prepare<'a>(
            &'a self,
            _: &'a str,
            _: &'a Path,
            _: &'a str,
            _: Options,
        ) -> Reply<'a, Estimate> {
            Box::pin(async { Ok(Estimate::default()) })
        }
        fn start<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn cancel<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn pause<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn resume<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Box::pin(async move {
                if id == "missing" || id == "d".repeat(32) {
                    return Err(Error::NotFound);
                }
                if id == "offline" || id == "e".repeat(32) {
                    return Err(Error::Unavailable);
                }
                Ok(Job {
                    id: id.into(),
                    printer: if id == "profiled" {
                        "profiled".into()
                    } else {
                        "p".into()
                    },
                    name: "Part".into(),
                    state: if id == "done" {
                        JobState::Done
                    } else {
                        JobState::Ready
                    },
                    estimate: Estimate::default(),
                    detail: None,
                    progress: None,
                    seconds_left: None,
                })
            })
        }
        fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }
    pub struct Matching {
        pub stall: bool,
    }
    impl Backend for Matching {
        fn bed_ready(&self, _: &str, _: Option<&str>) -> bool {
            true
        }
        fn queue_profile(&self, _: &str) -> Option<(String, Options)> {
            Some(("synthetic".into(), Options::default()))
        }
        fn printers(&self) -> Reply<'_, Vec<Printer>> {
            Box::pin(async move {
                if self.stall {
                    std::future::pending::<()>().await;
                }
                let mut p = printer();
                p.id = "profiled".into();
                Ok(vec![p])
            })
        }
        fn prepare<'a>(
            &'a self,
            _: &'a str,
            _: &'a Path,
            _: &'a str,
            _: Options,
        ) -> Reply<'a, Estimate> {
            Box::pin(async { Ok(Estimate::default()) })
        }
        fn start<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn cancel<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn pause<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn resume<'a>(&'a self, _: &'a str) -> Reply<'a, Job> {
            Box::pin(async { Err(Error::Unavailable) })
        }
        fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
            Bare.job(id)
        }
    }
    pub fn printer() -> Printer {
        Printer {
            id: "p".into(),
            name: "Printer".into(),
            model: "Synthetic".into(),
            state: PrinterState::Idle,
            controls: vec!["start".into(), "clear".into()],
            detail: None,
            needs_clearing: Some(false),
            needs_clearing_reason: None,
            job_id: None,
            job_name: None,
            camera: false,
            job_path: None,
            progress: Some(0.125),
            seconds_left: Some(42),
            nozzle_temperature: None,
            slots: Vec::new(),
            bed_temperature: None,
        }
    }
    #[tokio::test]
    async fn bare_backend_reports_exact_results() {
        let backend = Bare;
        let printers = backend.printers().await.unwrap();
        assert_eq!(printers.len(), 1);
        assert_eq!(printers[0].id, "p");
        let estimate = backend
            .prepare("job", Path::new("input.3mf"), "p", Options::default())
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(estimate).unwrap(),
            serde_json::to_value(Estimate::default()).unwrap()
        );
        for result in [
            backend.start("job").await,
            backend.cancel("job").await,
            backend.pause("p").await,
            backend.resume("p").await,
            backend.job("offline").await,
        ] {
            assert!(matches!(result, Err(Error::Unavailable)));
        }
        backend.forget("job").await.unwrap();
    }
    #[tokio::test]
    async fn matching_fixture_refuses_machine_controls() {
        let backend = Matching { stall: false };
        for result in [
            backend.start("job").await,
            backend.cancel("job").await,
            backend.pause("p").await,
            backend.resume("p").await,
        ] {
            assert!(matches!(result, Err(Error::Unavailable)));
        }
    }
    #[tokio::test]
    async fn conservative_defaults_and_state_names() {
        let backend = Bare;
        assert!(backend.queue_profile("p").is_none());
        assert!(backend.check_control("p").is_ok());
        assert_eq!(
            backend.check_action("p", "dance").unwrap_err().to_string(),
            "This printer does not support dance. Choose a supported control."
        );
        assert_eq!(
            backend
                .stop("p", "live", "Part", None)
                .await
                .unwrap_err()
                .to_string(),
            "Stop is not supported yet for this printer. Use the printer controls."
        );
        for (state, name) in [
            (PrinterState::Attention, "attention"),
            (PrinterState::Error, "error"),
            (PrinterState::Offline, "offline"),
        ] {
            assert_eq!(state.to_string(), name);
        }
    }
}

#[cfg(test)]
mod profile_boundary_tests {
    use super::*;
    #[test]
    fn profile_limit_and_one_past() {
        assert!(validate_profile_name(&"a".repeat(256)).is_ok());
        assert_eq!(
            validate_profile_name(&"a".repeat(257)).unwrap_err(),
            "Use plain profile names of 1–256 bytes."
        );
    }
}
