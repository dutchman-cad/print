//! Individually configured printers and their prepared jobs.

use crate::backend::{
    Backend, Error, Estimate, Job, JobState, JobSummary, Options, Printer, Reply,
};
use crate::prusalink::{Client, Snapshot};
use crate::safety::{file_bytes, hash};
use axum::body::Bytes;
use axum::http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

#[path = "printers_duet.rs"]
mod duet;
#[path = "printers_repetier.rs"]
mod repetier;
#[path = "printers_sliced.rs"]
mod sliced;
#[path = "printers_stop.rs"]
mod stop;

type MachineGuard = Option<OwnedMutexGuard<()>>;

#[derive(Clone, Serialize, Deserialize)]
struct Prepared {
    /// Decode only for Start: damaged slot data must never block Stop or Cancel.
    /// Only written for a job with chosen slots, so that other jobs keep their saved shape.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    slot_map: Value,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    slot_observation: Value,
    job: Job,
    path: PathBuf,
    digest: String,
    info: Value,
    remote: Option<String>,
    attempted: bool,
    filename: String,
    /// The plate of the stored 3MF that is checked and started.
    /// Left out for plate 1, as in jobs saved by earlier versions.
    #[serde(
        default = "crate::sliced::first_plate",
        skip_serializing_if = "crate::sliced::is_first_plate"
    )]
    plate: u32,
    #[serde(default)]
    staged: Option<String>,
    profiles: Value,
    #[serde(default)]
    history: Value,
    #[serde(default)]
    cancelling: bool,
    #[serde(skip)]
    revision: u64,
    #[serde(skip)]
    incarnation: Arc<()>,
}
pub struct Printers {
    costs: BTreeMap<String, crate::cost::Settings>,
    configs: Vec<crate::config::Printer>,
    clients: Vec<Option<Arc<Client>>>,
    bambu: BTreeMap<String, Arc<crate::bambu::Client>>,
    octoprint: BTreeMap<String, Arc<crate::octoprint::Client>>,
    moonraker: BTreeMap<String, Arc<crate::moonraker::Client>>,
    duet: BTreeMap<String, Arc<crate::duet::Client>>,
    repetier: BTreeMap<String, Arc<crate::repetier::Client>>,
    sdcp: BTreeMap<String, Arc<crate::elegoo_sdcp::Client>>,
    snapmaker: BTreeMap<String, Arc<crate::snapmaker::Client>>,
    slicers: BTreeMap<String, crate::slicer::Config>,
    jobs: Mutex<BTreeMap<String, Prepared>>,
    store: Option<PathBuf>,
    machines: BTreeMap<String, Arc<Mutex<()>>>,
    stop_commands: BTreeMap<String, Arc<Mutex<()>>>,
    // Non-cancel operations remain ordered through their outcome waits. Stop bypasses
    // this gate. Printer Stop has its own command mutex so held replies cannot block it.
    transitions: BTreeMap<String, Mutex<()>>,
    // What the queue learned about sliced files on other printers. Never used for a Start.
    fits: crate::sliced_fit::Fits,
    setups: sliced::Setups,
}
/// The same configuration support used by reports and action guards.
pub(crate) fn configured_controls(printer: &crate::config::Printer) -> Vec<&'static str> {
    match printer.kind.as_deref() {
        Some("bambu") => crate::bambu::controls(printer),
        Some("elegoo-sdcp") => crate::elegoo_sdcp::controls(printer),
        Some("snapmaker-2" | "snapmaker-j1") => crate::snapmaker::controls(),
        Some("repetier") => crate::repetier::controls(),
        Some("moonraker" | "snapmaker-u1") => crate::moonraker::controls(printer),
        _ => crate::backend::ALL_CONTROLS.to_vec(),
    }
}
fn not_sent(message: &str) -> Error {
    Error::NotSent(message.into())
}
// Only use at a read-only preflight boundary, never after dispatch.
pub(crate) fn before_send(error: Error) -> Error {
    match error {
        Error::Refused(message) => Error::NotSent(message),
        // A refused login comes before any control request is written.
        Error::Authentication => Error::NotSent(
            "Printer authentication failed. Nothing was sent; check its configured credentials."
                .into(),
        ),
        other => other,
    }
}
// For a read that precedes any control request: a failed read means nothing was sent.
pub(crate) fn unsent_read(error: Error) -> Error {
    match error {
        Error::Unavailable => Error::NotSent(
            "Cannot read the printer. Nothing was sent; read fresh status and confirm again."
                .into(),
        ),
        Error::Authentication => before_send(Error::Authentication),
        other => other,
    }
}
// Use only while opening the control request, before its HTTP bytes are written.
pub(crate) fn control_connect(error: Error, control: bool) -> Error {
    if !control {
        return error;
    }
    match error {
        Error::Unavailable => Error::NotSent(
            "Cannot connect to the printer. Nothing was sent; read fresh status and confirm again."
                .into(),
        ),
        other => before_send(other),
    }
}
fn refuse(message: &str) -> Error {
    Error::Refused(message.into())
}
fn ready(snapshot: &Snapshot) -> Result<(), Error> {
    if !matches!(snapshot.printer.detail.as_deref(), Some("IDLE" | "READY"))
        || snapshot.job.is_some()
        || snapshot
            .status
            .get("transfer")
            .is_some_and(|v| !v.is_null())
    {
        return Err(refuse("Printer is not idle and ready. Read status and resolve active work or attention before starting."));
    }
    Ok(())
}
impl Printers {
    pub fn new(config: crate::config::Config) -> Result<Self, String> {
        Self::build(config, false)
    }
    pub fn one_shot(config: crate::config::Config) -> Result<Self, String> {
        Self::build(config, true)
    }
    fn build(config: crate::config::Config, oneshot: bool) -> Result<Self, String> {
        config.validate()?;
        let clients = config
            .printers
            .iter()
            .cloned()
            .map(|p| {
                if matches!(
                    p.kind.as_deref(),
                    Some(
                        "bambu"
                            | "octoprint"
                            | "moonraker"
                            | "snapmaker-u1"
                            | "duet"
                            | "duet-sbc"
                            | "repetier"
                            | "elegoo-sdcp"
                            | "snapmaker-2"
                            | "snapmaker-j1"
                    )
                ) {
                    Ok(None)
                } else {
                    Client::new(p).map(|c| Some(Arc::new(c)))
                }
            })
            .collect::<Result<_, _>>()?;
        let bambu = config
            .printers
            .iter()
            .filter(|p| p.kind.as_deref() == Some("bambu"))
            .map(|p| {
                crate::bambu::Client::new(p.clone(), oneshot).map(|c| (p.id.clone(), Arc::new(c)))
            })
            .collect::<Result<_, _>>()?;
        let slicers = config
            .printers
            .iter()
            .filter(|p| !crate::config::sliceless(p) && !config.sliced_only(p))
            .map(|p| config.slicer_for(p).map(|s| (p.id.clone(), s.clone())))
            .collect::<Result<_, _>>()?;
        let octoprint = config
            .printers
            .iter()
            .filter(|p| p.kind.as_deref() == Some("octoprint"))
            .map(|p| crate::octoprint::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c))))
            .collect::<Result<_, _>>()?;
        let moonraker = config
            .printers
            .iter()
            .filter(|p| matches!(p.kind.as_deref(), Some("moonraker" | "snapmaker-u1")))
            .map(|p| crate::moonraker::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c))))
            .collect::<Result<_, _>>()?;
        let duet = config
            .printers
            .iter()
            .filter(|p| matches!(p.kind.as_deref(), Some("duet" | "duet-sbc")))
            .map(|p| crate::duet::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c))))
            .collect::<Result<_, _>>()?;
        let repetier = config
            .printers
            .iter()
            .filter(|p| p.kind.as_deref() == Some("repetier"))
            .map(|p| crate::repetier::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c))))
            .collect::<Result<_, _>>()?;
        let sdcp = config
            .printers
            .iter()
            .filter(|p| p.kind.as_deref() == Some("elegoo-sdcp"))
            .map(|p| {
                crate::elegoo_sdcp::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c)))
            })
            .collect::<Result<_, _>>()?;
        let snapmaker = config
            .printers
            .iter()
            .filter(|p| crate::snapmaker::is_kind(p.kind.as_deref()))
            .map(|p| crate::snapmaker::Client::new(p.clone()).map(|c| (p.id.clone(), Arc::new(c))))
            .collect::<Result<_, _>>()?;
        let machines = config
            .printers
            .iter()
            .map(|p| (p.id.clone(), Arc::new(Mutex::new(()))))
            .collect();
        let stop_commands = config
            .printers
            .iter()
            .map(|p| (p.id.clone(), Arc::new(Mutex::new(()))))
            .collect();
        let transitions = config
            .printers
            .iter()
            .map(|p| (p.id.clone(), Mutex::new(())))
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
            machines,
            stop_commands,
            transitions,
            configs: config.printers,
            clients,
            bambu,
            octoprint,
            moonraker,
            duet,
            repetier,
            sdcp,
            snapmaker,
            slicers,
            jobs: Mutex::new(BTreeMap::new()),
            store: None,
            fits: Default::default(),
            setups: Default::default(),
        })
    }
    pub fn with_store(mut self, path: PathBuf) -> Self {
        self.store = Some(path);
        self
    }
    pub async fn restore(&self, path: &Path) -> Result<(), String> {
        match crate::safety::read_state(path).await {
            Ok(bytes) if bytes.len() <= 16 << 20 => {
                let jobs: BTreeMap<String, Prepared> =
                    serde_json::from_slice(&bytes).map_err(|_| "Cannot read printer job state.")?;
                if jobs.len() > 5000 {
                    return Err("Too many saved jobs.".into());
                }
                *self.jobs.lock().await = jobs;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) if crate::safety::is_slow(&e) => Err(crate::safety::SLOW_READ.into()),
            _ => Err("Cannot read printer job state.".into()),
        }
    }
    pub async fn save(&self, path: &Path) -> Result<(), String> {
        let jobs = self.jobs.lock().await;
        let bytes = serde_json::to_vec(&*jobs).map_err(|_| "Cannot save printer jobs.")?;
        crate::safety::write_state(path, &bytes)
            .await
            .map_err(|_| "Cannot save printer jobs.".into())
    }
    async fn checkpoint(&self, jobs: &BTreeMap<String, Prepared>) -> Result<(), Error> {
        #[cfg(test)]
        if let Ok((delay, entered)) = TEST_PUBLISH_DELAY.try_with(Clone::clone) {
            entered.notify_one();
            tokio::time::sleep(delay).await;
        }
        if let Some(path) = &self.store {
            let bytes = serde_json::to_vec(jobs).map_err(|_| Error::Unavailable)?;
            crate::safety::write_state(path, &bytes)
                .await
                .map_err(|_| Error::Unavailable)?;
        }
        Ok(())
    }
    async fn machine(&self, printer: &str) -> Result<MachineGuard, Error> {
        Ok(Some(
            self.machines
                .get(printer)
                .ok_or(Error::NotFound)?
                .clone()
                .lock_owned()
                .await,
        ))
    }
    async fn stop_machine(&self, printer: &str) -> Result<MachineGuard, Error> {
        Ok(Some(
            self.stop_commands
                .get(printer)
                .ok_or(Error::NotFound)?
                .clone()
                .lock_owned()
                .await,
        ))
    }
    /// Waits until a cancellation can act, and returns the lock it must hold. A live job is
    /// cancelled even while a command reply is held. Before that, nothing can be cancelled on
    /// the printer, so the request waits for the upload or Start to end instead of being refused.
    async fn cancel_turn(
        &self,
        id: &str,
        printer: &str,
    ) -> Result<(MachineGuard, Prepared), Error> {
        let machine = self.machines.get(printer).ok_or(Error::NotFound)?;
        loop {
            let stop = self.stop_machine(printer).await?;
            // Try the lock before reading the record: once it is free, no Start is in flight.
            let free = machine.clone().try_lock_owned().ok();
            let mut target = self.tracked(id).await?;
            if target.job.state != JobState::Ready {
                return Ok((stop, target));
            }
            if let Some(free) = free {
                // An unattempted job must stay unstarted until its cancellation is saved.
                let guard = if target.attempted { stop } else { Some(free) };
                return Ok((guard, target));
            }
            // A waiting cancellation must not hold back Stop for another live job.
            drop(stop);
            if target.attempted {
                // An unreachable printer is reported by the cancellation itself.
                let _ = self.reconcile_job(&mut target).await;
            }
            if target.job.state == JobState::Ready {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    async fn tracked(&self, id: &str) -> Result<Prepared, Error> {
        self.jobs
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or(Error::NotFound)
    }
    // A result belongs to the exact record read before the I/O. A concurrent observation,
    // cancellation, or replacement wins; never resurrect a forgotten job.
    async fn publish(&self, target: &mut Prepared) -> Result<(), Error> {
        let mut jobs = self.jobs.lock().await;
        let current = jobs.get_mut(&target.job.id).ok_or(Error::NotFound)?;
        if !Arc::ptr_eq(&current.incarnation, &target.incarnation) {
            return Err(Error::NotFound);
        }
        if current.revision == target.revision
            && (current.job.state != target.job.state
                || current.job.progress != target.job.progress
                || current.job.seconds_left != target.job.seconds_left
                || current.staged != target.staged
                || current.job.detail != target.job.detail
                || current.remote != target.remote
                || current.cancelling != target.cancelling
                || current.attempted != target.attempted
                || current.history != target.history)
        {
            target.revision = target.revision.wrapping_add(1);
            *current = target.clone();
            self.checkpoint(&jobs).await?;
        } else {
            *target = current.clone();
        }
        Ok(())
    }
    async fn attempted(&self, target: &mut Prepared) -> Result<(), Error> {
        let mut jobs = self.jobs.lock().await;
        let current = jobs.get_mut(&target.job.id).ok_or(Error::NotFound)?;
        if !Arc::ptr_eq(&current.incarnation, &target.incarnation) {
            return Err(Error::NotFound);
        }
        if current.attempted || current.job.state != JobState::Ready {
            return Err(refuse(
                "Start was already attempted or cancelled. Read status; do not repeat Start.",
            ));
        }
        target.attempted = true;
        target.revision = current.revision.wrapping_add(1);
        *current = target.clone();
        self.checkpoint(&jobs).await
    }
    async fn validate_control(&self, target: &Prepared) -> Result<(), Error> {
        let jobs = self.jobs.lock().await;
        let current = jobs.get(&target.job.id).ok_or(Error::NotFound)?;
        if !Arc::ptr_eq(&current.incarnation, &target.incarnation) {
            return Err(Error::NotFound);
        }
        if !matches!(
            current.job.state,
            JobState::Ready | JobState::Printing | JobState::Paused
        ) || (current.revision != target.revision
            && (current.job.state != target.job.state
                || current.remote != target.remote
                || current.cancelling != target.cancelling))
        {
            return Err(Error::NotSent(
                "The tracked job changed. Read fresh status before another action.".into(),
            ));
        }
        Ok(())
    }
    async fn record_cancel(&self, target: &mut Prepared) -> Result<(), Error> {
        self.publish(target).await?;
        let mut jobs = self.jobs.lock().await;
        let current = jobs.get_mut(&target.job.id).ok_or(Error::NotFound)?;
        if !Arc::ptr_eq(&current.incarnation, &target.incarnation) {
            return Err(Error::NotFound);
        }
        current.cancelling = true;
        current.revision = current.revision.wrapping_add(1);
        *target = current.clone();
        self.checkpoint(&jobs).await
    }
    async fn poll_boundary(
        &self,
        target: &mut Prepared,
        guard: &mut MachineGuard,
    ) -> Result<(), Error> {
        self.publish(target).await?;
        guard.take();
        Ok(())
    }
    async fn reconcile_job(&self, target: &mut Prepared) -> Result<(), Error> {
        if !matches!(
            target.job.state,
            JobState::Ready | JobState::Printing | JobState::Paused | JobState::Ended
        ) || self.sdcp.contains_key(&target.job.printer)
            || self.snapmaker.contains_key(&target.job.printer)
        {
            // The saved terminal result remains valid after its staged file is removed;
            // Elegoo SDCP and monitoring-only Snapmaker printers never have tracked jobs.
        } else if self.bambu.contains_key(&target.job.printer) {
            self.reconcile_bambu(target).await?;
        } else if self.octoprint.contains_key(&target.job.printer) {
            self.reconcile_octoprint(target).await?;
        } else if self.moonraker.contains_key(&target.job.printer) {
            self.reconcile_moonraker(target).await?;
        } else if self.duet.contains_key(&target.job.printer) {
            self.reconcile_duet(target).await?;
        } else if self.repetier.contains_key(&target.job.printer) {
            self.reconcile_repetier(target).await?;
        } else {
            self.reconcile(target).await?;
        }
        self.publish(target).await?;
        // Reads only reconcile local records. Remote cleanup belongs to explicit actions.
        Ok(())
    }
    pub async fn reconcile_all(&self) -> Result<(), String> {
        let targets: Vec<_> = self
            .jobs
            .lock()
            .await
            .values()
            .filter(|p| p.attempted)
            .cloned()
            .collect();
        for mut target in targets {
            // Offline printers remain tracked; controls still require live reconciliation.
            let _ = self.reconcile_job(&mut target).await;
        }
        self.checkpoint(&*self.jobs.lock().await)
            .await
            .map_err(|e| e.to_string())
    }

    fn profiles(&self, printer: &str) -> Result<Value, Error> {
        let p = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        let mut profiles = serde_json::json!({"model":p.model,"printer":p.printer_profile,"print":p.print_profile,"material":p.filament_profile});
        // Left out when not set, so that jobs saved without the setting still match.
        if let Some(volume) = crate::build_volume::Volume::of(p).map_err(Error::Refused)? {
            profiles
                .as_object_mut()
                .ok_or(Error::Unavailable)?
                .insert("build_volume".into(), volume.describe().into());
        }
        Ok(profiles)
    }
    /// The setup of a job for an already sliced file, which also depends on the names that the
    /// file's printer model was compared with.
    fn sliced_profiles(&self, printer: &str) -> Result<Value, Error> {
        let mut profiles = self.profiles(printer)?;
        let p = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        // What makes printers identical beyond the above. Left out when not set, as below.
        for (name, value) in [
            ("setup", &p.setup),
            ("plate_type", &p.plate_type),
            ("nozzle_type", &p.nozzle_type),
        ] {
            if let Some(value) = value {
                profiles
                    .as_object_mut()
                    .ok_or(Error::Unavailable)?
                    .insert(name.into(), value.clone().into());
            }
        }
        // Left out when empty, so that jobs saved without the setting still match.
        if !p.sliced_for.is_empty() {
            profiles
                .as_object_mut()
                .ok_or(Error::Unavailable)?
                .insert("sliced_for".into(), p.sliced_for.clone().into());
        }
        Ok(profiles)
    }
    /// The setup a prepared job is bound to. Preset names identify the other slicers' setups;
    /// Cura has none, so its files stand in. Without them two Cura setups would look the same.
    async fn current_profiles(&self, printer: &str) -> Result<Value, Error> {
        let mut profiles = self.profiles(printer)?;
        if let Some(slicer) = self.cura(printer) {
            let files = crate::slicer::cura::fingerprint(slicer)
                .await
                .map_err(Error::Refused)?;
            profiles
                .as_object_mut()
                .ok_or(Error::Unavailable)?
                .insert("cura".into(), files.into());
        }
        Ok(profiles)
    }
    /// Whether the setup a job was prepared with changed. A file that was sliced elsewhere does
    /// not depend on the slicer's own files.
    async fn profiles_changed(&self, printer: &str, target: &Prepared) -> Result<bool, Error> {
        let current = if target.job.estimate.sliced {
            self.sliced_profiles(printer)?
        } else {
            self.current_profiles(printer).await?
        };
        Ok(current != target.profiles)
    }
    fn slicer(&self, printer: &str) -> Result<&crate::slicer::Config, Error> {
        self.slicers
            .get(printer)
            .ok_or_else(crate::sliced::needs_slicer)
    }
    fn cura(&self, printer: &str) -> Option<&crate::slicer::Config> {
        self.slicers.get(printer).filter(|s| s.kind == "cura")
    }
    fn client(&self, printer: &str) -> Result<&Client, Error> {
        self.configs
            .iter()
            .position(|p| p.id == printer)
            .and_then(|i| self.clients.get(i))
            .and_then(Option::as_deref)
            .ok_or(Error::NotFound)
    }
    async fn review_info(&self, client: &Client) -> Result<Value, Error> {
        let mut info = client.json("/api/v1/info").await?;
        let version = client.json("/api/version").await?;
        if info
            .get("serial")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
            || version
                .get("firmware")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            return Err(refuse("Printer serial or firmware is missing. Check PrusaLink setup and update its firmware before preparing again."));
        }
        // Only an absent value can use the commissioned fallback; invalid telemetry is refused.
        if info.get("nozzle_diameter").is_none_or(Value::is_null) {
            if let Some(diameter) = client.nozzle_diameter() {
                let object = info.as_object_mut().ok_or(Error::Unavailable)?;
                object.insert("nozzle_diameter".into(), serde_json::json!(diameter));
            }
        }
        if info
            .get("nozzle_diameter")
            .and_then(Value::as_f64)
            .is_none_or(|d| !d.is_finite() || d <= 0.0 || d > 10.0)
        {
            return Err(refuse("Printer nozzle diameter is unknown or invalid. Set nozzle_diameter to the installed size when the printer does not report it."));
        }
        if version
            .pointer("/capabilities/upload-by-put")
            .is_some_and(|v| v.as_bool() != Some(true))
        {
            return Err(refuse("Printer does not support the required PUT upload API. Update PrusaLink before preparing again."));
        }
        Ok(serde_json::json!({"info":info,"version":version}))
    }
    async fn reconcile_bambu(&self, target: &mut Prepared) -> Result<Printer, Error> {
        let client = self.bambu.get(&target.job.printer).ok_or(Error::NotFound)?;
        let live = client.snapshot().await;
        let name = target.filename.trim_end_matches(".gcode.3mf");
        if target.attempted
            && live.job_name.as_deref() == Some(name)
            && live.job_id.is_some()
            && (target.remote.is_none() || target.remote == live.job_id)
            && matches!(
                target.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            )
            && live.state != crate::backend::PrinterState::Offline
        {
            // A terminal report can only finish an execution previously observed active.
            let active = matches!(target.job.state, JobState::Printing | JobState::Paused);
            target.job.state = match live.detail.as_deref().and_then(|d| d.split("; ").next()) {
                Some("RUNNING" | "PREPARE")
                    if live.state == crate::backend::PrinterState::Printing =>
                {
                    JobState::Printing
                }
                Some("PAUSE") => JobState::Paused,
                Some("FINISH") if active && live.state == crate::backend::PrinterState::Idle => {
                    JobState::Done
                }
                Some("FAILED") if active && target.cancelling => JobState::Cancelled,
                Some("FAILED") if active => JobState::Failed,
                _ => target.job.state,
            };
            if matches!(target.job.state, JobState::Printing | JobState::Paused) {
                target.remote = live.job_id.clone();
            }
            target.job.progress = live.progress;
            target.job.seconds_left = live.seconds_left;
        }
        Ok(live)
    }
    async fn bambu_control(
        &self,
        target: &mut Prepared,
        action: &str,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        let client = self.bambu.get(&target.job.printer).ok_or(Error::NotFound)?;
        client.check_control()?;
        let live = self.reconcile_bambu(target).await?;
        if !target.attempted
            || target.remote.is_none()
            || target.remote != live.job_id
            || live.state == crate::backend::PrinterState::Offline
            || !matches!(target.job.state, JobState::Printing | JobState::Paused)
            || (action == "resume"
                && live.detail.as_deref().and_then(|d| d.split("; ").next()) != Some("PAUSE"))
            || (action != "cancel"
                && !matches!(
                    (
                        action,
                        live.detail.as_deref().and_then(|d| d.split("; ").next())
                    ),
                    ("pause", Some("RUNNING")) | ("resume", Some("PAUSE"))
                ))
        {
            return Err(not_sent(
                "No matching live job for this command. Read status to reconcile the printer.",
            ));
        }
        let (command, expected) = match action {
            "cancel" => ("stop", "FAILED"),
            "pause" => ("pause", "PAUSE"),
            _ => ("resume", "RUNNING"),
        };
        self.validate_control(target).await?;
        if action == "cancel" {
            self.record_cancel(target).await?;
        }
        self.publish(target).await?;
        let result = client
            .command(
                serde_json::json!({"print":{"command":command,"param":""}}),
                target.filename.trim_end_matches(".gcode.3mf"),
                expected,
                target.remote.as_deref(),
                guard,
            )
            .await;
        self.publish(target).await?;
        self.reconcile_bambu(target).await?;
        result?;
        if action == "cancel" {
            target.job.state = JobState::Cancelled;
        }
        Ok(target.job.clone())
    }
    async fn reconcile(&self, prepared: &mut Prepared) -> Result<Snapshot, Error> {
        let snapshot = self.client(&prepared.job.printer)?.snapshot().await?;
        self.observe_prusalink(prepared, &snapshot.printer);
        Ok(snapshot)
    }
    fn observe_prusalink(&self, prepared: &mut Prepared, live: &Printer) {
        if live.job_name.as_deref() == Some(prepared.filename.as_str())
            && prepared.attempted
            && matches!(
                prepared.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            )
        {
            if prepared.remote.is_none() {
                prepared.remote = live.job_id.clone();
            }
            if prepared.remote == live.job_id {
                prepared.job.state = match live.detail.as_deref() {
                    Some("PRINTING") => JobState::Printing,
                    Some("PAUSED") => JobState::Paused,
                    Some("FINISHED") => JobState::Done,
                    Some("STOPPED") => JobState::Cancelled,
                    Some("ERROR") => JobState::Failed,
                    _ => prepared.job.state,
                };
                prepared.job.progress = live.progress;
                prepared.job.seconds_left = live.seconds_left;
            }
        }
        if prepared.attempted
            && prepared.remote.is_some()
            && prepared.remote != live.job_id
            && live.state == crate::backend::PrinterState::Idle
            && matches!(
                prepared.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            )
        {
            prepared.job.state = match live.detail.as_deref() {
                Some("FINISHED") if live.job_id.is_none() => JobState::Done,
                Some("STOPPED") if live.job_id.is_none() => JobState::Cancelled,
                _ => JobState::Ended,
            };
            prepared.job.seconds_left = None;
        }
        if matches!(
            prepared.job.state,
            JobState::Ready | JobState::Printing | JobState::Paused | JobState::Ended
        ) {
            if let Some(outcome) = prepared.remote.as_deref().and_then(|id| {
                self.client(&prepared.job.printer)
                    .ok()?
                    .terminal(id, &prepared.filename)
            }) {
                prepared.job.state = outcome;
            }
        }
    }
    async fn control(&self, printer: &str, action: &str, expected: JobState) -> Result<Job, Error> {
        let _transition = self
            .transitions
            .get(printer)
            .ok_or(Error::NotFound)?
            .lock()
            .await;
        let mut guard = self.machine(printer).await?;
        let prusalink = self.client(printer).ok();
        let live_job = if let Some(client) = prusalink {
            client.snapshot().await.map_err(before_send)?.printer.job_id
        } else {
            None
        };
        let mut target = self
            .jobs
            .lock()
            .await
            .values()
            .find(|p| {
                p.job.printer == printer
                    && p.attempted
                    && p.job.state == expected
                    && (prusalink.is_none() || p.remote.is_some() && p.remote == live_job)
            })
            .cloned()
            .ok_or_else(|| {
                not_sent("No matching tracked job. Read status to reconcile the printer.")
            })?;
        let result = self.dispatch_control(&mut target, action, &mut guard).await;
        crate::stop_deadline::dispatched();
        self.publish(&mut target).await?;
        if target.job.state == JobState::Cancelled {
            Ok(target.job)
        } else {
            result.map(|_| target.job)
        }
    }
    async fn dispatch_control(
        &self,
        target: &mut Prepared,
        action: &str,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        if let Some(client) = self.sdcp.get(&target.job.printer) {
            Err(client.refusal(action))
        } else if let Some(client) = self.snapmaker.get(&target.job.printer) {
            Err(client.refusal())
        } else if self.moonraker.contains_key(&target.job.printer) {
            self.moonraker_control(target, action, guard).await
        } else if self.duet.contains_key(&target.job.printer) {
            self.duet_control(target, action, guard).await
        } else if self.repetier.contains_key(&target.job.printer) {
            self.repetier_control(target, action).await
        } else if self.octoprint.contains_key(&target.job.printer) {
            self.octoprint_control(target, action, guard).await
        } else if self.bambu.contains_key(&target.job.printer) {
            self.bambu_control(target, action, guard).await
        } else {
            self.control_job(target, action, guard).await
        }
    }
    async fn control_job(
        &self,
        target: &mut Prepared,
        action: &str,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        let snapshot = self.reconcile(target).await.map_err(before_send)?;
        let id = snapshot
            .printer
            .job_id
            .as_deref()
            .ok_or_else(|| not_sent("No live job is reported. Read status to reconcile it."))?;
        if target.remote.as_deref() != Some(id)
            || snapshot
                .job
                .as_ref()
                .and_then(|j| {
                    j.pointer("/file/display_name")
                        .or_else(|| j.pointer("/file/name"))
                })
                .and_then(Value::as_str)
                != Some(target.filename.as_str())
        {
            return Err(Error::NotSent(
                "The live job differs from the reviewed job. Read fresh status and confirm again."
                    .into(),
            ));
        }
        let expected = match action {
            "pause" => "PRINTING",
            "resume" => "PAUSED",
            _ => snapshot.printer.detail.as_deref().unwrap_or_default(),
        };
        if snapshot.printer.detail.as_deref() != Some(expected)
            || !matches!(expected, "PRINTING" | "PAUSED" | "ATTENTION" | "BUSY")
        {
            return Err(not_sent("Printer readiness is unknown or this transition is unavailable. Read fresh status."));
        }
        let path = if action == "cancel" {
            format!("/api/v1/job/{id}")
        } else {
            format!("/api/v1/job/{id}/{action}")
        };
        let client = self.client(&target.job.printer)?;
        let method = if action == "cancel" {
            Method::DELETE
        } else {
            Method::PUT
        };
        self.validate_control(target).await?;
        let response = client.request(method, &path, Bytes::new(), false).await;
        let (code, _) = response?;
        if code != StatusCode::NO_CONTENT {
            return Err(refuse(
                "Printer refused the job command. Read status before another action.",
            ));
        }
        if action == "cancel" {
            self.publish(target).await?;
        } else {
            self.poll_boundary(target, guard).await?;
        }
        self.wait_prusalink(target, action).await?;
        Ok(target.job.clone())
    }
}
impl Printers {
    /// Reads a printer's status. With `save`, PrusaLink observations of tracked jobs are
    /// saved; Stop reads without saving so a slow disk never spends its send budget.
    async fn read_printer(&self, id: &str, save: bool) -> Result<Printer, Error> {
        {
            if let Some(bambu) = self.bambu.get(id) {
                return Ok(bambu.snapshot().await);
            }
            if let Some(client) = self.sdcp.get(id) {
                return Ok(client.snapshot().await);
            }
            if let Some(client) = self.snapmaker.get(id) {
                return Ok(client.snapshot().await);
            }
            if let Some(client) = self.moonraker.get(id) {
                return Ok(crate::status_detail::read(
                    client.snapshot(),
                    |s| s.printer,
                    |e| client.offline(e),
                )
                .await);
            }
            if let Some(client) = self.duet.get(id) {
                return Ok(crate::status_detail::read(
                    client.snapshot(),
                    |s| s.printer,
                    |e| client.offline(e),
                )
                .await);
            }
            if let Some(client) = self.repetier.get(id) {
                return Ok(crate::status_detail::read(
                    client.snapshot(),
                    |s| s.printer,
                    |e| client.offline(e),
                )
                .await);
            }
            if let Some(client) = self.octoprint.get(id) {
                return Ok(crate::status_detail::read(
                    client.snapshot(),
                    |s| s.printer,
                    |e| client.offline(e),
                )
                .await);
            }
            let client = self.client(id)?;
            let targets: Vec<_> = self
                .jobs
                .lock()
                .await
                .values()
                .filter(|p| p.job.printer == id)
                .cloned()
                .collect();
            let live =
                crate::status_detail::read(client.snapshot(), |s| s.printer, |e| client.offline(e))
                    .await;
            for mut target in targets.into_iter().filter(|_| save) {
                self.observe_prusalink(&mut target, &live);
                // A forgotten job does not make a printer status read fail.
                if let Err(error) = self.publish(&mut target).await {
                    if !matches!(error, Error::NotFound) {
                        return Err(error);
                    }
                }
            }
            Ok(live)
        }
    }
    async fn wait_prusalink(&self, target: &mut Prepared, action: &str) -> Result<(), Error> {
        use std::time::Duration;
        use tokio::time::{sleep, timeout_at, Instant};
        let deadline = Instant::now()
            + Duration::from_secs(if matches!(action, "start" | "cancel") {
                25
            } else {
                10
            });
        let expected = match action {
            "pause" => JobState::Paused,
            "cancel" => JobState::Cancelled,
            _ => JobState::Printing,
        };
        let mut pending = false;
        loop {
            if let Ok(Ok(live)) = timeout_at(deadline, self.reconcile(target)).await {
                self.publish(target).await?;
                if target.job.state == JobState::Cancelled {
                    return Ok(());
                }
                if target.job.state == expected
                    && target.remote.is_some()
                    && target.remote == live.printer.job_id
                {
                    return Ok(());
                }
                if live
                    .printer
                    .job_name
                    .as_deref()
                    .is_some_and(|name| name != target.filename)
                    || target.remote.is_some() && target.remote != live.printer.job_id
                {
                    return Err(refuse(
                        "Live job changed while the command was pending. Read fresh status.",
                    ));
                }
            }
            if !pending {
                log_line!("PrusaLink {action} is pending. Waiting for fresh status; do not repeat the command.");
                pending = true;
            }
            if Instant::now() >= deadline {
                return Err(refuse("PrusaLink command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command."));
            }
            sleep(
                Duration::from_millis(250).min(deadline.saturating_duration_since(Instant::now())),
            )
            .await;
        }
    }
    async fn reconcile_octoprint(
        &self,
        target: &mut Prepared,
    ) -> Result<crate::octoprint::Snapshot, Error> {
        use crate::backend::PrinterState;
        let client = self
            .octoprint
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = client.snapshot().await?;
        let identity = format!("local/{}", target.filename);
        if target.attempted
            && live.printer.job_id.as_deref() == Some(identity.as_str())
            && live
                .job
                .pointer("/job/file/path")
                .and_then(Value::as_str)
                .is_none_or(|p| p == target.filename)
            && matches!(
                target.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            )
        {
            match live.printer.state {
                PrinterState::Printing => {
                    target.job.state = JobState::Printing;
                    target.remote = Some(identity);
                }
                PrinterState::Paused => {
                    target.job.state = JobState::Paused;
                    target.remote = Some(identity);
                }
                PrinterState::Idle if target.remote.is_some() => {
                    let file = client
                        .json(&format!("/api/files/local/{}", target.filename))
                        .await?;
                    if file.get("name").and_then(Value::as_str) != Some(target.filename.as_str())
                        || file.get("origin").and_then(Value::as_str) != Some("local")
                    {
                        return Err(refuse(
                            "Stored file identity differs from the tracked job. Read fresh status.",
                        ));
                    }
                    let history = crate::octoprint::history(&file);
                    if crate::octoprint::history_date(&history).is_some_and(|date| {
                        crate::octoprint::history_date(&target.history).is_none_or(|old| date > old)
                    }) {
                        target.job.state = match history.get("success").and_then(Value::as_bool) {
                            Some(true) => JobState::Done,
                            Some(false) if target.cancelling => JobState::Cancelled,
                            Some(false) => JobState::Failed,
                            None => target.job.state,
                        };
                    }
                }
                // Error flags alone cannot attribute a terminal outcome to this execution.
                _ => {}
            }
            target.job.progress = live.printer.progress;
            target.job.seconds_left = live.printer.seconds_left;
        }
        Ok(live)
    }
    async fn octoprint_control(
        &self,
        target: &mut Prepared,
        action: &str,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        let client = self
            .octoprint
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = self
            .reconcile_octoprint(target)
            .await
            .map_err(before_send)?;
        if !live.control_ready
            || !target.attempted
            || target.remote.is_none()
            || target.remote != live.printer.job_id
            || live
                .job
                .pointer("/job/file/path")
                .and_then(Value::as_str)
                .is_some_and(|p| p != target.filename)
            || !matches!(target.job.state, JobState::Printing | JobState::Paused)
            || !matches!(
                (action, live.printer.detail.as_deref(), live.printer.state),
                (
                    "pause",
                    Some("Printing" | "Printing from SD"),
                    crate::backend::PrinterState::Printing
                ) | (
                    "resume",
                    Some("Paused"),
                    crate::backend::PrinterState::Paused
                ) | (
                    "cancel",
                    Some(
                        "Printing"
                            | "Printing from SD"
                            | "Starting"
                            | "Starting print from SD"
                            | "Resuming"
                            | "Finishing"
                            | "Pausing"
                            | "Paused"
                            | "Cancelling"
                    ),
                    crate::backend::PrinterState::Printing | crate::backend::PrinterState::Paused
                )
            )
        {
            return Err(not_sent("No matching live job for this command or readiness is unknown. Read fresh status to reconcile the printer."));
        }
        let payload = if action == "cancel" {
            serde_json::json!({"command":"cancel"})
        } else {
            serde_json::json!({"command":"pause", "action": if action == "pause" {"pause"} else {"resume"}})
        };
        self.validate_control(target).await?;
        if action == "cancel" {
            self.record_cancel(target).await?;
        }
        let result = client.command("/api/job", payload).await;
        if result.is_err() {
            let _ = self.reconcile_octoprint(target).await;
            result?;
        }
        if action == "cancel" {
            self.publish(target).await?;
        } else {
            self.poll_boundary(target, guard).await?;
        }
        self.wait_octoprint(target, action).await?;
        Ok(target.job.clone())
    }
    async fn wait_octoprint(&self, target: &mut Prepared, action: &str) -> Result<(), Error> {
        use std::time::Duration;
        use tokio::time::{sleep, timeout_at, Instant};
        let budget = if matches!(action, "start" | "cancel") {
            25
        } else {
            10
        };
        let deadline = Instant::now() + Duration::from_secs(budget);
        let mut pending = false;
        loop {
            let fresh = timeout_at(deadline, self.reconcile_octoprint(target)).await;
            if let Ok(Ok(live)) = &fresh {
                self.publish(target).await?;
                if target.job.state == JobState::Cancelled {
                    return Ok(());
                }
                let matching = live.printer.job_id == target.remote
                    && live
                        .job
                        .pointer("/job/file/path")
                        .and_then(Value::as_str)
                        .is_none_or(|p| p == target.filename);
                let confirmed = matching
                    && match action {
                        "start" | "resume" => {
                            target.job.state == JobState::Printing
                                && matches!(
                                    live.printer.detail.as_deref(),
                                    Some("Printing" | "Printing from SD")
                                )
                                && live.printer.state == crate::backend::PrinterState::Printing
                        }
                        "pause" => {
                            target.job.state == JobState::Paused
                                && live.printer.state == crate::backend::PrinterState::Paused
                        }
                        _ => target.job.state == JobState::Cancelled,
                    };
                if confirmed {
                    return Ok(());
                }
                if live.printer.job_id.as_deref()
                    != Some(format!("local/{}", target.filename).as_str())
                {
                    return Err(refuse("Live file changed while the command was pending. Read fresh status to reconcile the job."));
                }
            }
            if !pending {
                log_line!("OctoPrint {action} is pending. Waiting for fresh status; do not repeat the command.");
                pending = true;
            }
            if Instant::now() >= deadline {
                return Err(refuse("OctoPrint command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command."));
            }
            sleep(
                Duration::from_millis(250).min(deadline.saturating_duration_since(Instant::now())),
            )
            .await;
        }
    }
    async fn start_octoprint(
        &self,
        target: &mut Prepared,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        if target.attempted || target.job.state != JobState::Ready {
            return Err(refuse("Start was already attempted. Check printer status to see whether the job started; do not repeat Start."));
        }
        if self.profiles_changed(&target.job.printer, target).await? {
            return Err(refuse("Printer model, tooling, material, or plate profiles changed. Prepare and review again."));
        }
        let client = self
            .octoprint
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = client.snapshot().await?;
        crate::octoprint::ready(&live)?;
        let info = client.review(&live).await?;
        let bytes = file_bytes(&target.path).await?;
        check_nozzle(&bytes, &info)?;
        if info != target.info {
            return Err(refuse("OctoPrint connection, version, build volume, or tooling changed. Prepare and review again."));
        }
        if hash(&bytes) != target.digest {
            return Err(refuse(
                "Prepared file changed. Prepare and review the job again.",
            ));
        }
        // Use a new remote name per preparation; refuse collisions rather than overwrite.
        let filename = target.filename.clone();
        let path = format!("/api/files/local/{filename}");
        let (code, _) = client
            .request(Method::GET, &path, Bytes::new(), "application/json", false)
            .await?;
        if code != StatusCode::NOT_FOUND {
            return Err(refuse("OctoPrint staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage."));
        }
        let live = client.snapshot().await?;
        crate::octoprint::ready(&live)?;
        let info = client.review(&live).await?;
        check_nozzle(&bytes, &info)?;
        if info != target.info {
            return Err(refuse(
                "OctoPrint machine profile or connection changed. Prepare and review again.",
            ));
        }
        let upload = async {
            client.upload(&filename, &bytes).await?;
            let uploaded = client.json(&path).await?;
            if uploaded.get("name").and_then(Value::as_str) != Some(filename.as_str())
                || uploaded.get("origin").and_then(Value::as_str) != Some("local")
                || uploaded.get("type").and_then(Value::as_str) != Some("machinecode")
                || uploaded.get("size").and_then(Value::as_u64) != Some(bytes.len() as u64)
                || uploaded
                    .get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p != filename)
            {
                return Err(refuse("The uploaded file differs from the reviewed file. Check its stored name, location, type, and size."));
            }
            Ok::<_, Error>(uploaded)
        }
        .await;
        let uploaded = match upload {
            Ok(uploaded) => uploaded,
            Err(error) => {
                if client.delete(&filename).await.is_err() {
                    return Err(refuse("OctoPrint upload failed and remote cleanup is unconfirmed. Inspect storage and remove the staged file before preparing again."));
                }
                return Err(error);
            }
        };
        target.staged = Some(filename.clone());
        self.publish(target).await?;
        target.history = crate::octoprint::history(&uploaded);
        let live = client.snapshot().await?;
        crate::octoprint::ready(&live)?;
        if client.review(&live).await? != target.info {
            return Err(refuse("OctoPrint machine profile or connection changed during upload. Prepare and review again."));
        }
        // Selection does not move the machine. Reconcile it before crossing the start boundary.
        client
            .command(
                &path,
                serde_json::json!({"command":"select", "print":false}),
            )
            .await?;
        let selected = client.snapshot().await?;
        crate::octoprint::ready(&selected)?;
        if selected.printer.job_id.as_deref() != Some(format!("local/{filename}").as_str())
            || selected
                .job
                .pointer("/job/file/path")
                .and_then(Value::as_str)
                .is_some_and(|p| p != filename)
            || selected
                .job
                .pointer("/job/file/size")
                .and_then(Value::as_u64)
                != Some(bytes.len() as u64)
        {
            return Err(refuse("Selected file differs from the reviewed upload. Read status and review selection before starting."));
        }
        self.attempted(target).await?;
        let reply = client
            .command("/api/job", serde_json::json!({"command":"start"}))
            .await;
        if reply.is_err() {
            let _ = self.reconcile_octoprint(target).await;
        }
        match reply {
            Err(Error::Unavailable) => return Err(refuse("The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.")),
            other => other?,
        }
        self.poll_boundary(target, guard).await?;
        self.wait_octoprint(target, "start").await?;
        Ok(target.job.clone())
    }
}
impl Printers {
    async fn reconcile_moonraker(
        &self,
        target: &mut Prepared,
    ) -> Result<crate::moonraker::Snapshot, Error> {
        let client = self
            .moonraker
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = client.snapshot().await?;
        let id = live.printer.job_id.as_deref();
        let baseline = target.history.get("job_id").and_then(Value::as_str);
        if target.attempted
            && id.is_some()
            && id != baseline
            && live.history.get("exists").and_then(Value::as_bool) == Some(true)
            && (target.remote.is_none() || target.remote.as_deref() == id)
            && live.printer.job_name.as_deref() == Some(target.filename.as_str())
            && live
                .history
                .pointer("/metadata/size")
                .and_then(Value::as_u64)
                == target.history.get("size").and_then(Value::as_u64)
            && matches!(
                target.job.state,
                JobState::Ready | JobState::Printing | JobState::Paused
            )
        {
            let outcome = match (
                live.history.get("status").and_then(Value::as_str),
                live.printer.state,
                live.printer.detail.as_deref(),
            ) {
                (Some("in_progress"), crate::backend::PrinterState::Printing, Some("printing")) => {
                    Some(JobState::Printing)
                }
                (Some("in_progress"), crate::backend::PrinterState::Paused, Some("paused")) => {
                    Some(JobState::Paused)
                }
                (Some("completed"), crate::backend::PrinterState::Idle, Some("complete")) => {
                    Some(JobState::Done)
                }
                (Some("cancelled"), crate::backend::PrinterState::Idle, Some("cancelled")) => {
                    Some(JobState::Cancelled)
                }
                (Some("error" | "klippy_shutdown" | "klippy_disconnect" | "interrupted"), _, _) => {
                    Some(JobState::Failed)
                }
                _ => None,
            };
            if let Some(outcome) = outcome {
                target.remote = live.printer.job_id.clone();
                target.job.state = outcome;
                target.job.progress = live.printer.progress;
                target.job.seconds_left = live.printer.seconds_left;
            }
        }
        Ok(live)
    }
    async fn moonraker_control(
        &self,
        target: &mut Prepared,
        action: &str,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        let client = self
            .moonraker
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = self
            .reconcile_moonraker(target)
            .await
            .map_err(before_send)?;
        if !target.attempted
            || !matches!(target.job.state, JobState::Printing | JobState::Paused)
            || target.remote.is_none()
            || target.remote != live.printer.job_id
            || live.printer.job_name.as_deref() != Some(target.filename.as_str())
            || live.history.get("exists").and_then(Value::as_bool) != Some(true)
            || live
                .history
                .pointer("/metadata/size")
                .and_then(Value::as_u64)
                != target.history.get("size").and_then(Value::as_u64)
            || live.history.get("status").and_then(Value::as_str) != Some("in_progress")
            || !matches!(
                (action, live.printer.state, live.printer.detail.as_deref()),
                (
                    "pause",
                    crate::backend::PrinterState::Printing,
                    Some("printing")
                ) | (
                    "resume",
                    crate::backend::PrinterState::Paused,
                    Some("paused")
                ) | (
                    "cancel",
                    crate::backend::PrinterState::Printing | crate::backend::PrinterState::Paused,
                    Some("printing" | "paused")
                )
            )
        {
            return Err(not_sent("No matching live job or readiness is unknown. Read fresh status to reconcile the printer."));
        }
        if action == "resume" {
            self.check_action(&target.job.printer, action)?;
            if client.review(&live).await.map_err(before_send)? != target.info {
                return Err(not_sent("Machine configuration or resume macros changed. Review the printer before resuming."));
            }
        }
        if live.objects.get("pause_resume").is_none() {
            return Err(not_sent("Printer control capability is missing. Review the installed pause and cancel macros."));
        }
        self.validate_control(target).await?;
        if let Err(error) = client.command(&format!("/printer/print/{action}")).await {
            let _ = self.reconcile_moonraker(target).await;
            return Err(error);
        }
        if action == "cancel" {
            self.publish(target).await?;
        } else {
            self.poll_boundary(target, guard).await?;
        }
        self.wait_moonraker(target, action).await?;
        Ok(target.job.clone())
    }
    async fn wait_moonraker(&self, target: &mut Prepared, action: &str) -> Result<(), Error> {
        use std::time::Duration;
        use tokio::time::{sleep, timeout_at, Instant};
        let deadline = Instant::now()
            + Duration::from_secs(if matches!(action, "start" | "cancel") {
                25
            } else {
                10
            });
        let expected = match action {
            "pause" => JobState::Paused,
            "cancel" => JobState::Cancelled,
            _ => JobState::Printing,
        };
        let mut pending = false;
        loop {
            if let Ok(Ok(live)) = timeout_at(deadline, self.reconcile_moonraker(target)).await {
                self.publish(target).await?;
                if target.job.state == JobState::Cancelled {
                    return Ok(());
                }
                if target.job.state == expected
                    && target.remote.is_some()
                    && target.remote == live.printer.job_id
                {
                    return Ok(());
                }
                if live
                    .printer
                    .job_name
                    .as_deref()
                    .is_some_and(|name| name != target.filename)
                    || target.remote.is_some() && target.remote != live.printer.job_id
                {
                    return Err(refuse(
                        "Live job changed while the command was pending. Read fresh status.",
                    ));
                }
            }
            if !pending {
                log_line!("Moonraker {action} is pending. Waiting for fresh status; do not repeat the command.");
                pending = true;
            }
            if Instant::now() >= deadline {
                return Err(refuse("Moonraker command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command."));
            }
            sleep(
                Duration::from_millis(250).min(deadline.saturating_duration_since(Instant::now())),
            )
            .await;
        }
    }
    async fn start_moonraker(
        &self,
        target: &mut Prepared,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        if target.attempted || target.job.state != JobState::Ready {
            return Err(refuse("Start was already attempted. Check printer status to see whether the job started; do not repeat Start."));
        }
        if self.profiles_changed(&target.job.printer, target).await? {
            return Err(refuse("Printer model, tooling, material, or plate profiles changed. Prepare and review again."));
        }
        let client = self
            .moonraker
            .get(&target.job.printer)
            .ok_or(Error::NotFound)?;
        let live = client.snapshot().await?;
        crate::moonraker::ready(&live)?;
        let bytes = file_bytes(&target.path).await?;
        let info = client.review(&live).await?;
        check_nozzle(&bytes, &info)?;
        if info != target.info {
            return Err(refuse("Machine identity, firmware, build volume, or tooling changed. Prepare and review again."));
        }
        if hash(&bytes) != target.digest {
            return Err(refuse(
                "Prepared file changed. Prepare and review the job again.",
            ));
        }
        let filename = target.filename.clone();
        let (code, _) = client
            .request(
                Method::GET,
                &format!("/server/files/metadata?filename={filename}"),
                Bytes::new(),
                "application/json",
                false,
            )
            .await?;
        if code != StatusCode::NOT_FOUND {
            return Err(refuse("Staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage."));
        }
        let fresh = client.snapshot().await?;
        crate::moonraker::ready(&fresh)?;
        check_nozzle(&bytes, &client.review(&fresh).await?)?;
        let staged = async {
            client.upload(&filename, &bytes).await?;
            let metadata = client.metadata(&filename).await?;
            if metadata.get("filename").and_then(Value::as_str) != Some(filename.as_str())
                || metadata.get("size").and_then(Value::as_u64) != Some(bytes.len() as u64)
            {
                return Err(refuse(
                    "Uploaded file metadata differs from the reviewed name or size. Prepare again.",
                ));
            }
            Ok(metadata)
        }
        .await;
        let metadata = match staged {
            Ok(metadata) => metadata,
            Err(error) => {
                if client.delete(&filename).await.is_err() {
                    return Err(refuse("Upload failed and remote cleanup is not confirmed. Inspect Moonraker storage and remove the staged file before preparing again."));
                }
                return Err(error);
            }
        };
        target.staged = Some(filename.clone());
        self.publish(target).await?;
        target.history =
            serde_json::json!({"job_id":metadata.get("job_id"),"size":metadata.get("size")});
        let live = client.snapshot().await?;
        crate::moonraker::ready(&live)?;
        if client.review(&live).await? != target.info {
            return Err(refuse(
                "Machine configuration changed during upload. Prepare and review again.",
            ));
        }
        self.attempted(target).await?;
        let reply = client
            .command(&format!("/printer/print/start?filename={filename}"))
            .await;
        if let Err(error) = reply {
            let _ = self.reconcile_moonraker(target).await;
            return Err(if matches!(error, Error::Unavailable) {
                refuse("The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.")
            } else {
                error
            });
        }
        self.poll_boundary(target, guard).await?;
        self.wait_moonraker(target, "start").await?;
        Ok(target.job.clone())
    }
}
impl Printers {
    async fn start_job(
        &self,
        target: &mut Prepared,
        guard: &mut MachineGuard,
    ) -> Result<Job, Error> {
        self.check_action(&target.job.printer, "start")?;
        // An attempted job is refused below in its printer's own words, never as a slot problem.
        if !target.attempted && !target.slot_observation.is_null() {
            crate::slots::check_snapshot(
                &target.slot_observation,
                self.printer(&target.job.printer).await?.slots,
            )?;
        }
        if self.moonraker.contains_key(&target.job.printer) {
            return self.start_moonraker(target, guard).await;
        }
        if self.duet.contains_key(&target.job.printer) {
            return self.start_duet(target, guard).await;
        }
        if self.repetier.contains_key(&target.job.printer) {
            return self.start_repetier(target, guard).await;
        }
        if self.octoprint.contains_key(&target.job.printer) {
            return self.start_octoprint(target, guard).await;
        }
        if let Some(client) = self.bambu.get(&target.job.printer) {
            client.check_control()?;
            if target.attempted || target.job.state != JobState::Ready {
                return Err(refuse("Start was already attempted. Read status to reconcile it; Start will not be repeated."));
            }
            if self.profiles_changed(&target.job.printer, target).await? {
                return Err(refuse(
                    "Printer profiles changed. Prepare and review again.",
                ));
            }
            client.ready().await?;
            let bytes = file_bytes(&target.path).await?;
            if hash(&bytes) != target.digest {
                return Err(refuse("Prepared 3MF changed. Prepare and review again."));
            }
            let profile = self
                .configs
                .iter()
                .find(|p| p.id == target.job.printer)
                .ok_or(Error::NotFound)?;
            let selected_map = crate::slots::saved(&target.slot_map)?;
            let slot_profile = crate::slots::configured(profile, selected_map)?;
            let name = target.filename.trim_end_matches(".gcode.3mf").to_owned();
            let payload = crate::bambu::start_payload(
                &slot_profile,
                &target.filename,
                &name,
                &bytes,
                target.plate,
            )?;
            if target.info != payload {
                return Err(refuse(
                    "Start configuration changed. Prepare and review again.",
                ));
            }
            crate::slots::review_selected(
                &bytes,
                &client.snapshot().await.slots,
                &slot_profile.ams_mapping,
            )?;
            client
                .upload_mapped(&target.filename, &bytes, target.plate, selected_map)
                .await?;
            target.staged = Some(target.filename.clone());
            self.publish(target).await?;
            client.ready().await?;
            let slots = client.snapshot().await.slots;
            crate::slots::check_snapshot(&target.slot_observation, slots.clone())?;
            crate::slots::review_selected(&bytes, &slots, &slot_profile.ams_mapping)?;
            self.attempted(target).await?;
            self.publish(target).await?;
            let result = client.command(payload, &name, "RUNNING", None, guard).await;
            self.publish(target).await?;
            self.reconcile_bambu(target).await?;
            result?;
            if target.job.state != JobState::Printing {
                return Err(refuse(
                    "Start is not confirmed. Read status to reconcile the job.",
                ));
            }
            return Ok(target.job.clone());
        }
        if target.attempted || target.job.state != JobState::Ready {
            return Err(refuse("Start was already attempted. Check printer status to see whether the job started; do not repeat Start."));
        }
        let client = self.client(&target.job.printer)?;
        if self.profiles_changed(&target.job.printer, target).await? {
            return Err(refuse("Printer model, tooling, material, or plate profiles changed. Prepare and review again."));
        }
        ready(&client.snapshot().await?)?;
        let current_info = self.review_info(client).await?;
        let bytes = file_bytes(&target.path).await?;
        if hash(&bytes) != target.digest {
            return Err(refuse(
                "Prepared file changed. Prepare and review the job again.",
            ));
        }
        // The unpacked text is dropped before the upload, which takes long.
        {
            let (text, _turn) = if target.filename.ends_with(".bgcode") {
                crate::upload::binary_text(bytes.clone()).await?
            } else {
                (bytes.clone(), None)
            };
            check_nozzle(&text, &current_info)?;
        }
        if current_info != target.info {
            return Err(refuse(
                "Machine identity, firmware, or tooling changed. Prepare and review the job again.",
            ));
        }
        let storage = client.json("/api/v1/storage").await?;
        let storage = client.storage(&storage, bytes.len() as u64)?;
        let path = format!("/api/v1/files/{storage}/{}", target.filename);
        ready(&client.snapshot().await?)?;
        let staged = async {
            let (code, _) = client
                .request(Method::PUT, &path, bytes.clone(), true)
                .await?;
            if code != StatusCode::CREATED {
                return Err(refuse(
                    "Printer refused the upload. Check storage before preparing again.",
                ));
            }
            let uploaded = client.json(&path).await?;
            if uploaded.get("type").and_then(Value::as_str) != Some("PRINT_FILE")
                || uploaded.get("size").and_then(Value::as_u64) != Some(bytes.len() as u64)
                || uploaded
                    .get("display_name")
                    .or_else(|| uploaded.get("name"))
                    .and_then(Value::as_str)
                    != Some(target.filename.as_str())
            {
                return Err(refuse(
                    "The uploaded file differs from the reviewed file. Prepare and review the job again.",
                ));
            }
            Ok(())
        }
        .await;
        if let Err(error) = staged {
            let cleanup = client
                .request(Method::DELETE, &path, Bytes::new(), false)
                .await;
            if !cleanup.is_ok_and(|(code, _)| {
                matches!(code, StatusCode::NO_CONTENT | StatusCode::NOT_FOUND)
            }) {
                return Err(refuse("Upload failed and cleanup is not confirmed. Inspect printer storage and remove the staged file before preparing again. No print was started."));
            }
            return Err(error);
        }
        target.staged = Some(path.clone());
        self.publish(target).await?;
        ready(&client.snapshot().await?)?;
        if self.review_info(client).await? != target.info {
            return Err(refuse("Machine identity, firmware, or tooling changed during upload. Prepare and review again."));
        }
        ready(&client.snapshot().await?)?;
        self.attempted(target).await?;
        let reply = client
            .request(Method::POST, &path, Bytes::new(), false)
            .await;
        self.poll_boundary(target, guard).await?;
        let fresh = self.reconcile(target).await;
        let (code, _) = match reply {
                Ok(value) => value,
                Err(Error::Authentication) => return Err(Error::Authentication),
                Err(error @ Error::NotSent(_)) => return Err(error),
                Err(_) => return Err(refuse("The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.")),
            };
        if code != StatusCode::NO_CONTENT {
            let _ = client.json("/api/v1/storage").await;
            return Err(refuse("Printer refused Start. Read status to reconcile the job. Start will not be repeated."));
        }
        let _ = fresh;
        self.poll_boundary(target, guard).await?;
        self.wait_prusalink(target, "start").await?;
        Ok(target.job.clone())
    }
}

impl Backend for Printers {
    fn statistics_slicer(&self, printer: &str) -> Option<String> {
        self.slicers.get(printer).map(|s| s.kind.clone())
    }
    fn cost_settings(&self, printer: &str) -> Option<crate::cost::Settings> {
        self.costs.get(printer).cloned()
    }
    fn plate_slicer(
        &self,
        printer: &str,
    ) -> Option<(crate::slicer::Config, crate::config::Printer)> {
        Some((
            self.slicers.get(printer)?.clone(),
            self.configs.iter().find(|p| p.id == printer)?.clone(),
        ))
    }
    fn plate_bed(&self, printer: &str) -> Result<crate::plates::Bed, Error> {
        crate::plates::Bed::of(
            self.configs
                .iter()
                .find(|p| p.id == printer)
                .ok_or(Error::NotFound)?,
        )
        .map_err(Error::Refused)
    }
    fn queue_profile(&self, printer: &str) -> Option<(String, Options)> {
        let p = self.configs.iter().find(|p| p.id == printer)?;
        Some((
            p.kind.clone().unwrap_or_else(|| "unknown".into()),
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

    fn queue_setup(&self, printer: &str) -> Option<String> {
        crate::slicer::cura::setup(self.slicers.get(printer)?)
    }

    fn history_file<'a>(&'a self, id: &'a str) -> Reply<'a, Option<(String, u64)>> {
        Box::pin(async move {
            let target = self
                .jobs
                .lock()
                .await
                .get(id)
                .cloned()
                .ok_or(Error::NotFound)?;
            let size = tokio::fs::metadata(&target.path)
                .await
                .map_err(|_| Error::Unavailable)?
                .len();
            Ok(Some((target.filename, size)))
        })
    }
    fn result_pieces<'a>(&'a self, id: &'a str) -> Reply<'a, Option<u32>> {
        Box::pin(async move {
            let target = self
                .jobs
                .lock()
                .await
                .get(id)
                .cloned()
                .ok_or(Error::NotFound)?;
            Ok(crate::slicer::result_pieces(target.path, target.plate).await)
        })
    }
    fn printer_kind(&self, printer: &str) -> &str {
        self.configs
            .iter()
            .find(|p| p.id == printer)
            .and_then(|p| p.kind.as_deref())
            .unwrap_or("prusalink")
    }
    fn tracked_job(&self, live: &Printer) -> Option<String> {
        live.job_id.as_ref()?;
        // Saving can hold this lock; leave the id out of one report rather than wait.
        let jobs = self.jobs.try_lock().ok()?;
        jobs.iter()
            .find(|(_, target)| {
                target.attempted
                    && target.job.printer == live.id
                    && target.remote == live.job_id
                    && matches!(
                        target.job.state,
                        JobState::Ready | JobState::Printing | JobState::Paused
                    )
            })
            .map(|(id, _)| id.clone())
    }
    fn controls(&self, printer: &str) -> Vec<&'static str> {
        self.configs
            .iter()
            .find(|p| p.id == printer)
            .map(configured_controls)
            .unwrap_or_default()
    }
    fn check_action(&self, printer: &str, action: &str) -> Result<(), Error> {
        fn not_sent(message: &str) -> Error {
            Error::NotSent(message.into())
        }
        if !self.configs.iter().any(|p| p.id == printer) {
            return Err(Error::NotFound);
        }
        if self.controls(printer).contains(&action) {
            return Ok(());
        }
        if let Some(client) = self.bambu.get(printer) {
            client.check_control()?;
        }
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal(action));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        if self.moonraker.contains_key(printer) && action == "resume" {
            return Err(not_sent(crate::moonraker::RESUME));
        }
        if self.repetier.contains_key(printer) {
            return Err(not_sent(match action {
                "pause" => crate::repetier::PAUSE,
                "resume" => crate::repetier::RESUME,
                "stop" => crate::repetier::STOP,
                _ => "This printer does not support this action. Choose a supported control.",
            }));
        }
        Err(not_sent(
            "This printer does not support this action. Choose a supported control.",
        ))
    }
    fn shutdown(&self) -> Reply<'_, ()> {
        Box::pin(async move {
            use futures_util::{stream::FuturesUnordered, StreamExt as _};
            let pending: FuturesUnordered<Reply<'_, ()>> = FuturesUnordered::new();
            for client in self.clients.iter().flatten() {
                pending.push(Box::pin(async move {
                    client.shutdown().await;
                    Ok(())
                }));
            }
            for client in self.bambu.values() {
                pending.push(Box::pin(async move {
                    client.shutdown().await;
                    Ok(())
                }));
            }
            for client in self.snapmaker.values() {
                pending.push(Box::pin(async move {
                    client.shutdown().await;
                    Ok(())
                }));
            }
            for client in self.sdcp.values() {
                pending.push(Box::pin(async move {
                    client.shutdown().await;
                    Ok(())
                }));
            }
            for client in self.moonraker.values() {
                pending.push(Box::pin(async move {
                    client.shutdown().await;
                    Ok(())
                }));
            }
            for client in self.duet.values() {
                pending.push(Box::pin(client.shutdown()));
            }
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                let mut pending = pending;
                while let Some(result) = pending.next().await {
                    let _ = result;
                }
            })
            .await
            .map_err(|_| Error::Unavailable)?;
            Ok(())
        })
    }

    fn review_action<'a>(
        &'a self,
        action: &'a str,
        printer: &'a str,
        job: Option<&'a str>,
    ) -> Reply<'a, ()> {
        let review = async move {
            self.check_action(printer, action)?;
            if matches!(action, "clear" | "stop") {
                return Ok(());
            }
            if let Some(client) = self.bambu.get(printer) {
                let live = client.snapshot().await;
                let jobs = self.jobs.lock().await;
                let target = job
                    .and_then(|id| jobs.get(id))
                    .or_else(|| {
                        jobs.values().find(|p| {
                            p.job.printer == printer
                                && p.remote.is_some()
                                && p.remote == live.job_id
                        })
                    })
                    .ok_or_else(|| {
                        not_sent("No matching tracked job. Read status to reconcile the printer.")
                    })?
                    .clone();
                drop(jobs);
                if action == "start" {
                    client.ready().await?;
                    if target.attempted || target.job.state != JobState::Ready {
                        return Err(refuse(
                            "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
                        ));
                    }
                    let bytes = file_bytes(&target.path).await?;
                    if hash(&bytes) != target.digest
                        || self.profiles_changed(printer, &target).await?
                    {
                        return Err(refuse(
                            "Prepared file or printer changed. Prepare and review again.",
                        ));
                    }
                    crate::slots::check_snapshot(&target.slot_observation, live.slots)?;
                    client
                        .check_materials_mapped(
                            &bytes,
                            target.plate,
                            crate::slots::saved(&target.slot_map)?,
                        )
                        .await?;
                } else if target.attempted
                    && (target.remote.is_none() || target.remote != live.job_id)
                {
                    return Err(Error::NotSent(
                        "The live job differs from the reviewed job. Read fresh status and confirm again.".into(),
                    ));
                }
                return Ok(());
            }
            if let Some(client) = self.moonraker.get(printer) {
                let live = client.snapshot().await?;
                let jobs = self.jobs.lock().await;
                let target = job
                    .and_then(|id| jobs.get(id))
                    .or_else(|| {
                        jobs.values().find(|p| {
                            p.job.printer == printer
                                && p.remote.is_some()
                                && p.remote == live.printer.job_id
                        })
                    })
                    .ok_or_else(|| {
                        not_sent("No matching tracked job. Read status to reconcile the printer.")
                    })?
                    .clone();
                drop(jobs);
                if action == "start" {
                    crate::moonraker::ready(&live)?;
                    if target.attempted || target.job.state != JobState::Ready {
                        return Err(refuse(
                            "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
                        ));
                    }
                    let bytes = file_bytes(&target.path).await?;
                    let info = client.review(&live).await?;
                    check_nozzle(&bytes, &info)?;
                    if hash(&bytes) != target.digest
                        || info != target.info
                        || self.profiles_changed(printer, &target).await?
                    {
                        return Err(refuse(
                            "Prepared file or printer changed. Prepare and review again.",
                        ));
                    }
                } else if target.attempted {
                    if target.remote.is_none()
                        || target.remote != live.printer.job_id
                        || live.printer.job_name.as_deref() != Some(target.filename.as_str())
                        || !matches!(live.printer.detail.as_deref(), Some("printing" | "paused"))
                    {
                        return Err(not_sent("The live job differs from the reviewed job or readiness is unknown. Read fresh status."));
                    }
                    if action == "resume" && client.review(&live).await? != target.info {
                        return Err(not_sent("Review the printer configuration and commission resume before resuming."));
                    }
                }
                return Ok(());
            }
            if let Some(client) = self.duet.get(printer) {
                let live = client.snapshot().await?;
                let jobs = self.jobs.lock().await;
                let target = job
                    .and_then(|id| jobs.get(id))
                    .or_else(|| {
                        jobs.values().find(|p| {
                            p.job.printer == printer && p.remote.is_some() && p.remote == live.file
                        })
                    })
                    .ok_or_else(|| {
                        not_sent("No matching tracked job. Read status to reconcile the printer.")
                    })?
                    .clone();
                drop(jobs);
                if action == "start" {
                    crate::duet::ready(&live)?;
                    if target.attempted || target.job.state != JobState::Ready {
                        return Err(refuse(
                            "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
                        ));
                    }
                    let bytes = file_bytes(&target.path).await?;
                    let info = client.review().await?;
                    check_nozzle(&bytes, &info)?;
                    if hash(&bytes) != target.digest
                        || info != target.info
                        || self.profiles_changed(printer, &target).await?
                    {
                        return Err(refuse(
                            "Prepared file or printer changed. Prepare and review again.",
                        ));
                    }
                } else if target.attempted
                    && (target.remote.is_none()
                        || target.remote != live.file
                        || !matches!(
                            live.status.as_deref(),
                            Some("processing" | "paused" | "pausing")
                        ))
                {
                    return Err(not_sent("The live job differs from the reviewed job or readiness is unknown. Read fresh status."));
                }
                return Ok(());
            }
            if let Some(client) = self.repetier.get(printer) {
                return self.review_repetier(client, action, printer, job).await;
            }
            if let Some(client) = self.octoprint.get(printer) {
                let live = client.snapshot().await?;
                let jobs = self.jobs.lock().await;
                let target = job
                    .and_then(|id| jobs.get(id))
                    .or_else(|| {
                        jobs.values().find(|p| {
                            p.job.printer == printer
                                && p.remote.is_some()
                                && p.remote == live.printer.job_id
                        })
                    })
                    .ok_or_else(|| {
                        not_sent("No matching tracked job. Read status to reconcile the printer.")
                    })?
                    .clone();
                drop(jobs);
                if action == "start" {
                    crate::octoprint::ready(&live)?;
                    if target.attempted || target.job.state != JobState::Ready {
                        return Err(refuse(
                            "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
                        ));
                    }
                    let bytes = file_bytes(&target.path).await?;
                    let info = client.review(&live).await?;
                    check_nozzle(&bytes, &info)?;
                    if hash(&bytes) != target.digest
                        || info != target.info
                        || self.profiles_changed(printer, &target).await?
                    {
                        return Err(refuse(
                            "Prepared file or printer changed. Prepare and review again.",
                        ));
                    }
                } else if target.attempted
                    && (!live.control_ready
                        || target.remote.is_none()
                        || target.remote != live.printer.job_id
                        || live
                            .job
                            .pointer("/job/file/path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| p != target.filename))
                {
                    return Err(not_sent("The live job differs from the reviewed job or readiness is unknown. Read fresh status."));
                }
                return Ok(());
            }
            let snapshot = self.client(printer)?.snapshot().await?;
            let jobs = self.jobs.lock().await;
            let target = if let Some(id) = job {
                jobs.get(id)
            } else {
                jobs.values().find(|p| {
                    p.job.printer == printer
                        && p.remote.is_some()
                        && p.remote == snapshot.printer.job_id
                })
            }
            .ok_or_else(|| {
                not_sent("No matching tracked job. Read status to reconcile the printer.")
            })?
            .clone();
            drop(jobs);
            if action == "start" {
                ready(&snapshot)?;
                if target.attempted || target.job.state != JobState::Ready {
                    return Err(refuse(
                        "Start was already attempted. Check printer status to see whether the job started; do not repeat Start.",
                    ));
                }
                let bytes = file_bytes(&target.path).await?;
                let info = self.review_info(self.client(printer)?).await?;
                check_nozzle(&bytes, &info)?;
                if hash(&bytes) != target.digest
                    || info != target.info
                    || self.profiles_changed(printer, &target).await?
                {
                    return Err(refuse(
                        "Prepared file or printer changed. Prepare and review again.",
                    ));
                }
            } else if target.attempted {
                let filename = snapshot
                    .job
                    .as_ref()
                    .and_then(|j| {
                        j.pointer("/file/display_name")
                            .or_else(|| j.pointer("/file/name"))
                    })
                    .and_then(Value::as_str);
                if target.remote.is_none()
                    || target.remote != snapshot.printer.job_id
                    || filename != Some(target.filename.as_str())
                {
                    return Err(Error::NotSent(
                        "The live job differs from the reviewed job. Read fresh status and confirm again.".into(),
                    ));
                }
            }
            Ok(())
        };
        Box::pin(async move {
            let result = review.await;
            if matches!(action, "stop" | "cancel" | "pause" | "resume") {
                result.map_err(before_send)
            } else {
                result
            }
        })
    }
    fn printer<'a>(&'a self, id: &'a str) -> Reply<'a, Printer> {
        Box::pin(async move { self.read_printer(id, true).await })
    }
    fn restore_jobs<'a>(&'a self, path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async move {
            self.restore(path).await.map_err(Error::Failed)?;
            self.reconcile_all().await.map_err(Error::Failed)?;
            Ok(())
        })
    }
    fn persist_jobs<'a>(&'a self, path: &'a Path) -> Reply<'a, ()> {
        Box::pin(async move { self.save(path).await.map_err(Error::Failed) })
    }
    fn bed_ready(&self, printer: &str, detail: Option<&str>) -> bool {
        self.client(printer).is_ok() && detail == Some("READY")
    }
    fn check_control(&self, printer: &str) -> Result<(), Error> {
        if let Some(client) = self.bambu.get(printer) {
            client.check_control()
        } else if let Some(client) = self.sdcp.get(printer) {
            client.check_control()
        } else if let Some(client) = self.snapmaker.get(printer) {
            client.check_control()
        } else {
            Ok(())
        }
    }

    fn latches_terminal_reports(&self, printer: &str) -> bool {
        self.bambu.contains_key(printer)
            || self.octoprint.contains_key(printer)
            || self.moonraker.contains_key(printer)
            || self.duet.contains_key(printer)
            || self.repetier.contains_key(printer)
            || self.sdcp.contains_key(printer)
    }
    fn clear<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            self.check_action(id, "clear")?;
            if let Some(client) = self.bambu.get(id) {
                client.acknowledge();
            }
            if let Some(client) = self.moonraker.get(id) {
                client.acknowledge();
            }
            if let Some(client) = self.octoprint.get(id) {
                client.acknowledge();
            }
            if let Some(client) = self.duet.get(id) {
                client.acknowledge();
            }
            if let Some(client) = self.repetier.get(id) {
                client.acknowledge();
            }
            if let Some(client) = self.sdcp.get(id) {
                client.acknowledge();
            }
            Ok(())
        })
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async {
            let targets: Vec<_> = self.jobs.lock().await.values().cloned().collect();
            let mut tasks = tokio::task::JoinSet::new();
            for (index, config) in self.configs.iter().enumerate() {
                if let Some(client) = self.moonraker.get(&config.id).cloned() {
                    tasks.spawn(async move {
                        (
                            index,
                            crate::status_detail::read(
                                client.snapshot(),
                                |s| s.printer,
                                |e| client.offline(e),
                            )
                            .await,
                        )
                    });
                } else if let Some(client) = self.duet.get(&config.id).cloned() {
                    tasks.spawn(async move {
                        (
                            index,
                            crate::status_detail::read(
                                client.snapshot(),
                                |s| s.printer,
                                |e| client.offline(e),
                            )
                            .await,
                        )
                    });
                } else if let Some(client) = self.repetier.get(&config.id).cloned() {
                    tasks.spawn(async move {
                        (
                            index,
                            crate::status_detail::read(
                                client.snapshot(),
                                |s| s.printer,
                                |e| client.offline(e),
                            )
                            .await,
                        )
                    });
                } else if let Some(client) = self.bambu.get(&config.id).cloned() {
                    tasks.spawn(async move { (index, client.snapshot().await) });
                } else if let Some(client) = self.sdcp.get(&config.id).cloned() {
                    tasks.spawn(async move { (index, client.snapshot().await) });
                } else if let Some(client) = self.snapmaker.get(&config.id).cloned() {
                    tasks.spawn(async move { (index, client.snapshot().await) });
                } else if let Some(client) = self.octoprint.get(&config.id).cloned() {
                    tasks.spawn(async move {
                        (
                            index,
                            crate::status_detail::read(
                                client.snapshot(),
                                |s| s.printer,
                                |e| client.offline(e),
                            )
                            .await,
                        )
                    });
                } else if let Some(client) = self.clients.get(index).and_then(Clone::clone) {
                    tasks.spawn(async move {
                        (
                            index,
                            crate::status_detail::read(
                                client.snapshot(),
                                |s| s.printer,
                                |e| client.offline(e),
                            )
                            .await,
                        )
                    });
                }
            }
            let mut printers = BTreeMap::new();
            while let Some(result) = tasks.join_next().await {
                if let Ok((index, printer)) = result {
                    printers.insert(index, printer);
                }
            }
            if printers.len() != self.configs.len() {
                return Err(Error::Unavailable);
            }
            for mut target in targets {
                if self.client(&target.job.printer).is_ok() {
                    if let Some(printer) = printers.values().find(|p| p.id == target.job.printer) {
                        self.observe_prusalink(&mut target, printer);
                        if let Err(error) = self.publish(&mut target).await {
                            if !matches!(error, Error::NotFound) {
                                return Err(error);
                            }
                        }
                    }
                }
            }
            Ok(printers.into_values().collect())
        })
    }
    fn check_stl(&self, printer: &str, options: &Options) -> Result<(), Error> {
        let profile = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal("prepare"));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        crate::sliced::check_no_plate(options)?;
        self.slicer(printer)?
            .check_stl(profile, options)
            .map_err(Error::Refused)
    }
    fn check_gcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        let profile = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal("prepare"));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        crate::sliced::check_gcode(profile, options)
    }
    fn check_sliced<'a>(
        &'a self,
        files: &'a str,
        file: &'a Path,
        source: &'a str,
        printer: &'a str,
        options: &'a Options,
        fresh: bool,
    ) -> Reply<'a, ()> {
        Box::pin(self.check_other(files, file, source, printer, options, fresh))
    }
    fn sliced_fit(&self, files: &str, printer: &str) -> Option<Result<(), String>> {
        self.fits.last(files, printer)
    }
    fn check_bgcode(&self, printer: &str, options: &Options) -> Result<(), Error> {
        let profile = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal("prepare"));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        crate::sliced::check_bgcode(profile, options)
    }
    fn prepare<'a>(
        &'a self,
        id: &'a str,
        path: &'a Path,
        printer: &'a str,
        options: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async move {
            options.validate().map_err(Error::Refused)?;
            let profile = self
                .configs
                .iter()
                .find(|p| p.id == printer)
                .ok_or(Error::NotFound)?;
            if let Some(client) = self.sdcp.get(printer) {
                return Err(client.refusal("prepare"));
            }
            if let Some(client) = self.snapmaker.get(printer) {
                return Err(client.refusal());
            }
            let slot_profile = crate::slots::configured(profile, options.slot_map.as_deref())?;
            let sliced = crate::sliced::read(path, profile, &options).await?;
            if sliced.is_none() {
                // Nothing to do on the printer for a model this printer cannot slice.
                self.slicer(printer)?;
            }
            let cura = sliced.is_none() && self.cura(printer).is_some();
            if cura
                && (options.printer_profile.is_some()
                    || options.print_profile.is_some()
                    || options.filament_profile.is_some())
            {
                return Err(refuse(crate::slicer::CURA_NAMES));
            }
            for (label, selected, configured) in [
                (
                    "printer",
                    &options.printer_profile,
                    &profile.printer_profile,
                ),
                ("print", &options.print_profile, &profile.print_profile),
                (
                    "material",
                    &options.filament_profile,
                    &profile.filament_profile,
                ),
            ] {
                if selected.is_some() && selected != configured {
                    return Err(Error::Refused(format!("The {label} profile differs from this printer's configured profile. Review its configuration first.")));
                }
            }
            if let Some(client) = self.bambu.get(printer) {
                let status = client.snapshot().await;
                if status.state == crate::backend::PrinterState::Offline {
                    return Err(Error::Unavailable);
                }
                let mut output = if let Some(sliced) = sliced {
                    sliced
                } else {
                    let slicer = crate::slicer::Slicer::new(self.slicer(printer)?.clone())
                        .map_err(|_| {
                            Error::Failed(
                                "Cannot find OrcaSlicer. Set slicer.path to its executable.".into(),
                            )
                        })?;
                    slicer
                        .prepare(path, profile, &options, crate::slicer::OutputKind::ThreeMf)
                        .await
                        .map_err(|error| {
                            Error::Failed(format!(
                                "Cannot slice this job. {}",
                                crate::slicer::advice_in(&error)
                                    .unwrap_or("Check the configured OrcaSlicer profiles.")
                            ))
                        })?
                };
                let bytes = file_bytes(&output.path).await?;
                crate::slots::check_file_map(&bytes, options.slot_map.as_deref())?;
                let filename = format!("dutchman-{}.gcode.3mf", hash(id.as_bytes()));
                crate::slots::append_review(
                    &mut output.estimate,
                    &bytes,
                    &status.slots,
                    &slot_profile.ams_mapping,
                    options.slot_map.as_deref(),
                );
                // Monitor-only preparation remains available; executable review is required for control.
                let info = if profile.lan_control {
                    crate::bambu::start_payload(
                        &slot_profile,
                        &filename,
                        filename.trim_end_matches(".gcode.3mf"),
                        &bytes,
                        output.plate,
                    )
                    .map_err(|error| match error {
                        Error::Refused(message) => Error::Refused(format!(
                            "{message}{}",
                            output.estimate.note.as_deref().unwrap_or_default()
                        )),
                        other => other,
                    })?
                } else {
                    Value::Null
                };
                crate::sliced_model::check_file(
                    profile,
                    &bytes,
                    Some(output.plate),
                    &mut output.estimate,
                )
                .await?;
                let profiles = if output.estimate.sliced {
                    self.sliced_profiles(printer)?
                } else {
                    self.profiles(printer)?
                };
                let mut jobs = self.jobs.lock().await;
                if jobs.len() >= 5000 || jobs.contains_key(id) {
                    return Err(refuse("Job storage is full or this id is already in use."));
                }
                jobs.insert(
                    id.into(),
                    Prepared {
                        // Someone chose slots by what was in them. Without a choice, the check
                        // of each filament's material at Start is enough.
                        slot_observation: if options.slot_map.is_some() {
                            crate::slots::snapshot(status.slots)?
                        } else {
                            Value::Null
                        },
                        slot_map: options
                            .slot_map
                            .clone()
                            .map(Value::String)
                            .unwrap_or(Value::Null),
                        job: Job {
                            detail: None,
                            id: id.into(),
                            printer: printer.into(),
                            name: options.name.unwrap_or_else(|| "Print job".into()),
                            state: JobState::Ready,
                            estimate: output.estimate.clone(),
                            progress: None,
                            seconds_left: None,
                        },
                        path: output.path,
                        digest: hash(&bytes),
                        info,
                        remote: None,
                        attempted: false,
                        filename,
                        plate: output.plate,
                        profiles,
                        history: Value::Null,
                        staged: None,
                        cancelling: false,
                        revision: 0,
                        incarnation: Arc::new(()),
                    },
                );
                return Ok(output.estimate);
            }
            let info = self.review_ready(printer).await?;
            let (mut output, profiles) = if let Some(sliced) = sliced {
                (sliced, self.sliced_profiles(printer)?)
            } else {
                let slicer =
                    crate::slicer::Slicer::new(self.slicer(printer)?.clone()).map_err(|_| {
                        Error::Failed(
                            "Cannot find the slicer. Set slicer.path to its executable.".into(),
                        )
                    })?;
                let profiles = self.current_profiles(printer).await?;
                let output = slicer
                    .prepare(path, profile, &options, crate::slicer::OutputKind::Gcode)
                    .await
                    .map_err(|error| {
                        Error::Failed(if let Some(advice) = crate::slicer::advice_in(&error) {
                            format!("Cannot slice this job. {advice}")
                        } else if cura {
                            "Cannot slice this job. Check slicer.path and the Cura definition and settings files.".into()
                        } else {
                            "Cannot slice this job. Check the configured slicer profiles.".into()
                        })
                    })?;
                if self.current_profiles(printer).await? != profiles {
                    return Err(refuse(
                        "Cura definition or settings files changed during slicing. Prepare again.",
                    ));
                }
                (output, profiles)
            };
            let bytes = file_bytes(&output.path).await?;
            // Binary G-code is sent as it is, and checked as the text it unpacks to.
            let binary =
                crate::upload::ModelKind::from_name(path) == Some(crate::upload::ModelKind::Bgcode);
            let (text, turn) = if binary {
                crate::upload::binary_text(bytes.clone()).await?
            } else {
                if let Err(message) = crate::upload::text_gcode(&bytes) {
                    return Err(message.map_or_else(
                        || refuse("Use text G-code. Binary G-code support is not established for this printer."),
                        Error::Refused,
                    ));
                }
                (bytes.clone(), None)
            };
            check_nozzle(&text, &info).map_err(|error| match error {
                error if output.estimate.sliced => crate::sliced::explain_nozzle(error),
                Error::Refused(message)
                    if cura && message.starts_with("Sliced nozzle diameter is missing.") =>
                {
                    refuse(CURA_NOZZLE)
                }
                error => error,
            })?;
            // The text that was unpacked, so that a binary file's model is read too.
            crate::sliced_model::check_file(profile, &text, None, &mut output.estimate).await?;
            let slots = self.printer(printer).await?.slots;
            crate::slots::append_review(
                &mut output.estimate,
                &text,
                &slots,
                &slot_profile.ams_mapping,
                None,
            );
            drop((text, turn));
            // No printer but a Bambu reports its filament, so the person is asked to look.
            if output.estimate.sliced {
                if let Some(filament) = &profile.filament_profile {
                    let filament = serde_json::Value::from(filament.as_str());
                    output
                        .estimate
                        .note
                        .get_or_insert_with(String::new)
                        .push_str(&format!(" Check that the loaded filament is {filament}, as this printer's filament_profile says."));
                }
            }
            crate::plates::annotate(path, &mut output.estimate).await;
            // The printer tells the two apart by the ending.
            let ending = if binary { "bgcode" } else { "gcode" };
            let filename = format!("dutchman-{}.{ending}", hash(id.as_bytes()));
            let job = Job {
                detail: None,
                id: id.into(),
                printer: printer.into(),
                name: options.name.unwrap_or_else(|| "Print job".into()),
                state: JobState::Ready,
                estimate: output.estimate.clone(),
                progress: None,
                seconds_left: None,
            };
            let mut jobs = self.jobs.lock().await;
            if jobs.len() >= 5000 || jobs.contains_key(id) {
                return Err(refuse("Job storage is full or this id is already in use."));
            }
            jobs.insert(
                id.into(),
                Prepared {
                    slot_map: Value::Null,
                    slot_observation: Value::Null,
                    job,
                    path: output.path,
                    digest: hash(&bytes),
                    info,
                    remote: None,
                    attempted: false,
                    filename,
                    plate: output.plate,
                    profiles,
                    history: Value::Null,
                    staged: None,
                    cancelling: false,
                    revision: 0,
                    incarnation: Arc::new(()),
                },
            );
            self.checkpoint(&jobs).await?;
            Ok(output.estimate)
        })
    }
    fn copy_job<'a>(&'a self, id: &'a str, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            let mut jobs = self.jobs.lock().await;
            let source = jobs.get(id).ok_or(Error::NotFound)?;
            if source.job.state != JobState::Ready
                || source.attempted
                || source.cancelling
                || source.staged.is_some()
            {
                return Err(refuse(
                    "Only a job that was never started can be copied. Prepare a new job.",
                ));
            }
            if jobs.len().saturating_add(ids.len()) > 5000
                || ids.iter().any(|id| jobs.contains_key(id))
            {
                return Err(refuse("Job storage is full or this id is already in use."));
            }
            // The name on the printer comes from the job id. Each copy needs its own, so that
            // status and Stop can tell the copies apart.
            let old = hash(id.as_bytes());
            let mut next = jobs.clone();
            for id in ids {
                let new = hash(id.as_bytes());
                let mut copy = source.clone();
                copy.job.id = id.clone();
                copy.filename = copy.filename.replace(&old, &new);
                rename(&mut copy.info, &old, &new);
                copy.revision = 0;
                copy.incarnation = Arc::new(());
                next.insert(id.clone(), copy);
            }
            // A state file over this size is refused at the next restart.
            if serde_json::to_vec(&next)
                .map_err(|_| Error::Unavailable)?
                .len()
                > 16 << 20
            {
                return Err(refuse(
                    "Job storage has no room for these copies. Remove queue entries or ask for fewer copies.",
                ));
            }
            self.checkpoint(&next).await.map_err(|_| Error::NotSaved)?;
            *jobs = next;
            Ok(())
        })
    }
    fn drop_copies<'a>(&'a self, ids: &'a [String]) -> Reply<'a, ()> {
        Box::pin(async move {
            let mut jobs = self.jobs.lock().await;
            for id in ids {
                jobs.remove(id);
            }
            self.checkpoint(&jobs).await
        })
    }
    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let printer = self.tracked(id).await?.job.printer;
            let _transition = self
                .transitions
                .get(&printer)
                .ok_or(Error::NotFound)?
                .lock()
                .await;
            let mut guard = self.machine(&printer).await?;
            let mut target = self.tracked(id).await?;
            let result = self.start_job(&mut target, &mut guard).await;
            self.publish(&mut target).await?;
            if guard.is_none() {
                guard = self.machine(&printer).await?;
                target = self.tracked(id).await?;
            }
            self.cleanup_staged(&mut target).await;
            self.publish(&mut target).await?;
            drop(guard);
            if target.job.state == JobState::Cancelled {
                Ok(target.job)
            } else {
                result.map(|_| target.job)
            }
        })
    }
    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let target = self.tracked(id).await?;
            if target.attempted && matches!(target.job.state, JobState::Printing | JobState::Paused)
            {
                crate::stop_deadline::run(self.cancel_bounded(id)).await
            } else {
                self.cancel_bounded(id).await
            }
        })
    }

    fn stop<'a>(
        &'a self,
        printer: &'a str,
        identity: &'a str,
        name: &'a str,
        path: Option<&'a str>,
    ) -> Reply<'a, Printer> {
        Box::pin(async move { self.stop_live(printer, identity, name, path).await })
    }
    fn pause<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            self.check_action(printer, "pause")?;
            crate::stop_deadline::control(self.control(printer, "pause", JobState::Printing)).await
        })
    }
    fn resume<'a>(&'a self, printer: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            self.check_action(printer, "resume")?;
            crate::stop_deadline::control(self.control(printer, "resume", JobState::Paused)).await
        })
    }
    fn job_summaries<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, JobSummary>> {
        Box::pin(async move {
            let jobs = self.jobs.lock().await;
            Ok(ids
                .iter()
                .filter_map(|id| {
                    let stored = jobs.get(*id)?;
                    let mut summary = JobSummary::from(&stored.job);
                    summary.ready &= !stored.attempted;
                    Some(((*id).to_owned(), summary))
                })
                .collect())
        })
    }
    fn waiting_jobs<'a>(&'a self, ids: &'a [&'a str]) -> Reply<'a, HashMap<String, Job>> {
        Box::pin(async move {
            let jobs = self.jobs.lock().await;
            Ok(ids
                .iter()
                .filter_map(|id| {
                    let stored = jobs.get(*id)?;
                    (stored.job.state == JobState::Ready && !stored.attempted && !stored.cancelling)
                        .then(|| ((*id).to_owned(), stored.job.clone()))
                })
                .collect())
        })
    }
    fn never_started<'a>(&'a self, id: &'a str) -> Reply<'a, bool> {
        Box::pin(async move { Ok(self.waiting_jobs(&[id]).await?.contains_key(id)) })
    }
    fn job_printer<'a>(&'a self, id: &'a str) -> Reply<'a, String> {
        Box::pin(async move { Ok(self.tracked(id).await?.job.printer) })
    }
    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let mut target = self.tracked(id).await?;
            if target.attempted || target.staged.is_some() && target.job.state != JobState::Ready {
                self.reconcile_job(&mut target).await?;
            }
            Ok(target.job)
        })
    }
    fn forget<'a>(&'a self, id: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            let printer = self
                .jobs
                .lock()
                .await
                .get(id)
                .map(|p| p.job.printer.clone());
            let _guard = if let Some(printer) = printer {
                self.machine(&printer).await?
            } else {
                None
            };
            if let Ok(mut target) = self.tracked(id).await {
                if target.job.state == JobState::Ready && !target.attempted {
                    target.job.state = JobState::Cancelled;
                }
                self.cleanup_staged(&mut target).await;
            }
            let mut jobs = self.jobs.lock().await;
            jobs.remove(id);
            self.checkpoint(&jobs).await?;
            Ok(())
        })
    }
}

/// Replace one job's file name in the reviewed start settings.
pub(crate) fn rename(value: &mut Value, old: &str, new: &str) {
    match value {
        Value::String(text) if text.contains(old) => *text = text.replace(old, new),
        Value::Array(values) => values.iter_mut().for_each(|v| rename(v, old, new)),
        Value::Object(values) => values.values_mut().for_each(|v| rename(v, old, new)),
        _ => {}
    }
}

pub(crate) const CURA_NOZZLE: &str = "CuraEngine did not write the nozzle diameter, so it cannot be checked. Add the comment line ; nozzle_diameter = 0.4, with the size in machine_nozzle_size, to machine_start_gcode in the Cura files. Then prepare again.";

// PrusaSlicer's text output includes the resolved printer setting in its comments.
pub(crate) fn check_nozzle(bytes: &[u8], info: &Value) -> Result<(), Error> {
    // Refuses lines that this check and the printer could read differently.
    let _ = crate::gcode_lines::lines(bytes)?;
    if let Some(tools) = info.pointer("/info/tools").and_then(Value::as_array) {
        return crate::moonraker::check_tools(bytes, tools);
    }
    let mut values = Vec::new();
    for region in [
        bytes.get(..bytes.len().min(256 << 10)),
        bytes.get(bytes.len().saturating_sub(256 << 10)..),
    ]
    .into_iter()
    .flatten()
    {
        let text = String::from_utf8_lossy(region);
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("; nozzle_diameter =") {
                let value = value.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| refuse("Cannot verify the sliced nozzle diameter. Use a single-nozzle PrusaSlicer profile."))?;
                values.push(value);
            }
        }
    }
    let sliced = values.first().copied().ok_or_else(|| refuse("Sliced nozzle diameter is missing. Export PrusaSlicer text G-code with its settings comments."))?;
    let installed = info
        .pointer("/info/nozzle_diameter")
        .or_else(|| info.pointer("/profile/extruder/nozzleDiameter"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| refuse("Printer nozzle diameter is unknown. Check the selected printer profile before preparing again."))?;
    if values.iter().any(|v| (*v - sliced).abs() > 0.0001) || (installed - sliced).abs() > 0.0001 {
        return Err(Error::Refused(format!("Installed nozzle is {installed} mm; sliced profile requires {sliced} mm. Fit the matching nozzle or slice with the matching profile.")));
    }
    Ok(())
}

#[cfg(test)]
mod locking_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    async fn fixture(path: PathBuf) -> Printers {
        let config = crate::config::Config {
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
            printers: Vec::new(),
            server: Default::default(),
            projects: Default::default(),
        };
        let backend = Printers::new(config).unwrap().with_store(path);
        let target: Prepared = serde_json::from_value(serde_json::json!({
            "job":{"id":"one","printer":"test","name":"Synthetic","state":"ready","estimate":{},"progress":null,"seconds_left":null},
            "path":"synthetic.gcode","digest":"synthetic","info":null,"remote":null,
            "attempted":false,"filename":"synthetic.gcode","profiles":null
        })).unwrap();
        backend.jobs.lock().await.insert("one".into(), target);
        backend
    }

    #[tokio::test]
    async fn copies_get_their_own_file_name_and_are_added_together() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("jobs.json");
        let backend = fixture(store.clone()).await;
        let name = |id: &str| format!("dutchman-{}.gcode.3mf", hash(id.as_bytes()));
        {
            let mut jobs = backend.jobs.lock().await;
            let source = jobs.get_mut("one").unwrap();
            source.filename = name("one");
            source.info =
                serde_json::json!({"print":{"url":format!("file:///sdcard/{}", name("one"))}});
        }
        let ids = ["two".to_owned(), "three".to_owned()];
        backend.copy_job("one", &ids).await.unwrap();
        let restored = fixture(store.clone()).await;
        restored.restore(&store).await.unwrap();
        for id in &ids {
            let copy = restored.tracked(id).await.unwrap();
            assert_eq!(copy.job.id, *id);
            assert_eq!(copy.job.state, JobState::Ready);
            assert_eq!(copy.filename, name(id));
            assert_eq!(
                copy.info["print"]["url"],
                format!("file:///sdcard/{}", name(id))
            );
            assert_eq!(copy.path, PathBuf::from("synthetic.gcode"));
            assert!(!copy.attempted);
        }
        // An id already in use adds none of the copies.
        let ids = ["four".to_owned(), "two".to_owned()];
        assert!(backend.copy_job("one", &ids).await.is_err());
        assert_eq!(backend.jobs.lock().await.len(), 3);

        backend.drop_copies(&ids).await.unwrap();
        assert_eq!(backend.jobs.lock().await.len(), 2);
    }

    #[tokio::test]
    async fn only_an_untouched_ready_job_waits_and_can_be_copied() {
        let dir = tempfile::tempdir().unwrap();
        let backend = fixture(dir.path().join("jobs.json")).await;
        let untouched = backend.tracked("one").await.unwrap();
        let ids = ["two".to_owned()];
        assert!(backend
            .waiting_jobs(&["one"])
            .await
            .unwrap()
            .contains_key("one"));
        for case in ["printing", "attempted", "cancelling", "staged"] {
            let mut job = untouched.clone();
            match case {
                "printing" => job.job.state = JobState::Printing,
                "attempted" => job.attempted = true,
                "cancelling" => job.cancelling = true,
                _ => job.staged = Some("synthetic".into()),
            }
            backend.jobs.lock().await.insert("one".into(), job);
            assert!(
                matches!(backend.copy_job("one", &ids).await, Err(Error::Refused(_))),
                "{case}"
            );
            // A leftover upload doesn't keep a job from waiting.
            let waits = backend.waiting_jobs(&["one"]).await.unwrap();
            assert_eq!(waits.contains_key("one"), case == "staged", "{case}");
        }
        assert_eq!(backend.jobs.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn attempted_jobs_and_failed_saves_make_no_copies() {
        let dir = tempfile::tempdir().unwrap();
        let backend = fixture(dir.path().join("missing/jobs.json")).await;
        let ids = ["two".to_owned()];
        let error = backend.copy_job("one", &ids).await.unwrap_err();
        assert!(matches!(error, Error::NotSaved));
        assert_eq!(backend.jobs.lock().await.len(), 1);

        let backend = fixture(dir.path().join("jobs.json")).await;
        backend.jobs.lock().await.get_mut("one").unwrap().attempted = true;
        let error = backend.copy_job("one", &ids).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Only a job that was never started can be copied. Prepare a new job."
        );
        assert_eq!(backend.jobs.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn tracked_job_needs_a_matching_live_execution_and_never_waits() {
        let dir = tempfile::tempdir().unwrap();
        let backend = fixture(dir.path().join("jobs.json")).await;
        let live = |printer: &str, job: Option<&str>| -> Printer {
            serde_json::from_value(serde_json::json!({
                "id": printer, "name": "Synthetic", "model": "Synthetic",
                "state": "printing", "controls": [], "job_id": job
            }))
            .unwrap()
        };
        assert_eq!(backend.tracked_job(&live("test", Some("77"))), None);
        {
            let mut jobs = backend.jobs.lock().await;
            let target = jobs.get_mut("one").unwrap();
            target.attempted = true;
            target.remote = Some("77".into());
            target.job.state = JobState::Printing;
            // A save holds this lock; the printer list, which Stop needs, must not wait for it.
            assert_eq!(backend.tracked_job(&live("test", Some("77"))), None);
        }
        assert_eq!(
            backend.tracked_job(&live("test", Some("77"))).as_deref(),
            Some("one")
        );
        assert_eq!(backend.tracked_job(&live("test", Some("78"))), None);
        assert_eq!(backend.tracked_job(&live("test", None)), None);
        assert_eq!(backend.tracked_job(&live("other", Some("77"))), None);
        backend.jobs.lock().await.get_mut("one").unwrap().job.state = JobState::Done;
        assert_eq!(backend.tracked_job(&live("test", Some("77"))), None);
    }

    #[tokio::test]
    async fn concurrent_attempts_checkpoint_exactly_one_start_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.json");
        let backend = fixture(path.clone()).await;
        let mut first = backend.tracked("one").await.unwrap();
        let mut second = first.clone();
        let (a, b) = tokio::join!(
            backend.attempted(&mut first),
            backend.attempted(&mut second)
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let saved: Value =
            serde_json::from_slice(&crate::safety::read_state(&path).await.unwrap()).unwrap();
        assert_eq!(saved.pointer("/one/attempted"), Some(&Value::Bool(true)));
        assert!(backend.attempted(&mut second).await.is_err());
    }

    #[tokio::test]
    async fn failed_checkpoint_never_authorizes_start_or_a_retry() {
        let dir = tempfile::tempdir().unwrap();
        let backend = fixture(dir.path().join("missing/jobs.json")).await;
        let mut target = backend.tracked("one").await.unwrap();
        assert!(matches!(
            backend.attempted(&mut target).await,
            Err(Error::Unavailable)
        ));
        assert!(backend.attempted(&mut target).await.is_err());
    }

    #[tokio::test]
    async fn stale_results_cannot_overwrite_cancelled_forgotten_or_replaced_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.json");
        let backend = fixture(path.clone()).await;
        let mut late = backend.tracked("one").await.unwrap();
        let mut current = late.clone();
        current.job.state = JobState::Cancelled;
        backend.publish(&mut current).await.unwrap();
        late.job.state = JobState::Printing;
        backend.publish(&mut late).await.unwrap();
        assert_eq!(late.job.state, JobState::Cancelled);
        backend.jobs.lock().await.remove("one");
        assert!(matches!(
            backend.publish(&mut late).await,
            Err(Error::NotFound)
        ));
        let replacement = fixture(path).await.tracked("one").await.unwrap();
        backend.jobs.lock().await.insert("one".into(), replacement);
        assert!(matches!(
            backend.publish(&mut late).await,
            Err(Error::NotFound)
        ));
        assert_eq!(
            backend.tracked("one").await.unwrap().job.state,
            JobState::Ready
        );
    }
}

#[cfg(test)]
mod bed_rule_tests {
    use super::configured_controls;
    use crate::config::{Printer, PRINTER_KINDS};

    /// Every printer is a 3D printer with a bed, so any configuration that can start a job
    /// must also offer the bed-clear acknowledgement. A new kind that breaks this fails here.
    #[test]
    fn every_kind_that_starts_has_a_bed_check() {
        for kind in PRINTER_KINDS {
            for (lan_control, resume_commissioned, profile) in [
                (false, false, None),
                (true, true, None),
                (false, false, Some("resin")),
                (false, false, Some("centauri")),
            ] {
                let printer = Printer {
                    kind: Some((*kind).into()),
                    lan_control,
                    resume_commissioned,
                    profile: profile.map(Into::into),
                    ..Default::default()
                };
                let controls = configured_controls(&printer);
                if controls.contains(&"start") {
                    assert!(
                        controls.contains(&"clear"),
                        "{kind} can start without a bed check: {controls:?}"
                    );
                }
            }
        }
    }

    /// Read the rendered table rows, so changing support requires updating the guide.
    #[test]
    fn stop_table_matches_every_configured_kind() {
        let guide = include_str!("../../../docs/print.md");
        let section = guide.split("## Stop: read this first").nth(1).unwrap();
        let section = section.split("\n## ").next().unwrap();
        // Only the Stop table: it starts at its header and ends at the first non-table line.
        let table: Vec<_> = section
            .lines()
            .skip_while(|line| !line.starts_with("| Printer kind |"))
            .take_while(|line| line.starts_with('|'))
            .filter(|line| line.starts_with("| ["))
            .map(|line| {
                let mut cells = line.split('|').skip(1);
                (cells.next().unwrap().trim(), cells.next().unwrap().trim())
            })
            .collect();
        let mut covered = std::collections::BTreeSet::new();
        for kind in PRINTER_KINDS {
            for lan_control in [false, true] {
                for resume_commissioned in [false, true] {
                    for profile in [None, Some("resin"), Some("centauri")] {
                        let label = match *kind {
                            "prusalink" => "[PrusaLink]",
                            "octoprint" => "[OctoPrint]",
                            "moonraker" => "[Moonraker]",
                            "snapmaker-u1" => "[Snapmaker U1]",
                            "duet" | "duet-sbc" => "[Duet]",
                            "bambu" => "[Bambu]",
                            "repetier" => "[Repetier-Server]",
                            "snapmaker-2" | "snapmaker-j1" => "[Snapmaker 2.0, J1 and Artisan]",
                            "elegoo-sdcp" if profile == Some("resin") => "[Elegoo resin]",
                            "elegoo-sdcp" => "[Elegoo Centauri]",
                            _ => panic!("Add {kind} to the Stop table and its coverage"),
                        };
                        let rows: Vec<_> = table
                            .iter()
                            .filter(|(heading, _)| {
                                heading.contains(label)
                                    && (*kind != "bambu"
                                        || heading.contains("control disabled") != lan_control)
                            })
                            .collect();
                        assert_eq!(rows.len(), 1, "Missing or duplicate Stop row for {kind}");
                        let (heading, description) = rows.first().unwrap();
                        covered.insert(*heading);
                        let printer = Printer {
                            kind: Some((*kind).into()),
                            lan_control,
                            resume_commissioned,
                            profile: profile.map(Into::into),
                            ..Default::default()
                        };
                        assert_eq!(
                            configured_controls(&printer).contains(&"stop"),
                            !description.starts_with("Refuses printer Stop"),
                            "{kind}, lan_control={lan_control}, profile={profile:?}: {description}"
                        );
                    }
                }
            }
        }
        // Simulation uses the Backend trait's default controls, independently of printer kinds.
        use crate::backend::Backend;
        let simulated = crate::simulated::coverage_tests::backend();
        let (heading, description) = table
            .iter()
            .find(|(heading, _)| heading.contains("[Simulated]"))
            .unwrap();
        assert_eq!(
            simulated.controls("demo").contains(&"stop"),
            !description.starts_with("Refuses printer Stop")
        );
        covered.insert(*heading);
        assert_eq!(covered.len(), table.len(), "Every Stop row needs coverage");
    }

    #[test]
    fn an_unlisted_kind_is_refused_naming_the_listed_ones() {
        let text = "[backend]\nkind = \"printers\"\n\n[[printers]]\nkind = \"plotter\"\nid = \"p\"\nname = \"P\"\nmodel = \"P\"\n";
        let error = crate::config::Config::from_text(text, None).err().unwrap();
        assert!(error.contains("one of: prusalink"), "{error}");
        for kind in PRINTER_KINDS {
            assert!(error.contains(kind), "{error}");
        }
    }
}

#[cfg(test)]
#[path = "printers_branch_tests.rs"]
mod branch_tests;

#[cfg(test)]
mod saved_shape_tests {
    use super::Prepared;

    #[test]
    fn saved_jobs_keep_identity_and_attempted_state() {
        // Written by hand, not by Prepared's serializer, which would hide a newly
        // required field. Keep this as it is: people have files in this shape.
        let bytes = br#"{
            "11111111111111111111111111111111": {
                "job":{"id":"11111111111111111111111111111111","printer":"demo",
                    "name":"Waiting","state":"ready","estimate":{},
                    "progress":null,"seconds_left":null},
                "path":"synthetic.gcode","digest":"synthetic-digest","info":{},
                "remote":null,"attempted":false,"filename":"synthetic.gcode",
                "staged":null,"profiles":{},"history":{},"cancelling":false
            },
            "22222222222222222222222222222222": {
                "job":{"id":"22222222222222222222222222222222","printer":"demo",
                    "name":"Printing","state":"printing","estimate":{},
                    "progress":0.25,"seconds_left":90},
                "path":"synthetic.gcode","digest":"synthetic-digest","info":{},
                "remote":"synthetic.gcode","attempted":true,"filename":"synthetic.gcode",
                "staged":null,"profiles":{},"history":{},"cancelling":false
            }
        }"#;
        let jobs: std::collections::BTreeMap<String, Prepared> =
            serde_json::from_slice(bytes).unwrap();
        assert_eq!(jobs.len(), 2);
        for (id, prepared) in &jobs {
            assert_eq!(id, &prepared.job.id);
            assert_eq!(
                prepared.attempted,
                prepared.job.state == crate::backend::JobState::Printing
            );
        }
        let rewritten = serde_json::to_value(&jobs).unwrap();
        assert_eq!(
            rewritten,
            serde_json::from_slice::<serde_json::Value>(bytes).unwrap()
        );
    }
}

impl Printers {
    async fn cancel_bounded(&self, id: &str) -> Result<Job, Error> {
        let printer = self.tracked(id).await?.job.printer;
        self.check_action(&printer, "cancel")?;
        let (mut guard, mut target) = self.cancel_turn(id, &printer).await?;
        if target.job.state == JobState::Cancelled {
            return Ok(target.job);
        }
        let result = if !target.attempted && target.job.state == JobState::Ready {
            target.job.state = JobState::Cancelled;
            Ok(target.job.clone())
        } else {
            let dispatch = self.dispatch_control(&mut target, "cancel", &mut guard);
            if crate::stop_deadline::current().is_some() {
                dispatch.await
            } else {
                crate::stop_deadline::run(dispatch).await
            }
        };
        crate::stop_deadline::dispatched();
        self.publish(&mut target).await?;
        if guard.is_none() {
            guard = self.stop_machine(&printer).await?;
            target = self.tracked(id).await?;
        }
        self.cleanup_staged(&mut target).await;
        self.publish(&mut target).await?;
        drop(guard);
        if target.job.state == JobState::Cancelled {
            Ok(target.job)
        } else {
            result.map(|_| target.job)
        }
    }
}

#[cfg(test)]
tokio::task_local! {
    static TEST_PUBLISH_DELAY: (std::time::Duration, Arc<tokio::sync::Notify>);
}

#[cfg(test)]
#[path = "slots/prepared_tests.rs"]
mod slot_state_tests;
