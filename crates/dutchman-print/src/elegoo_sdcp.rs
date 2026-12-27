//! Elegoo SDCP printers over WebSocket, handwritten from CBD's public SDCP V3 specification
//! (resin) and public Centauri Carbon protocol notes (FDM). Centauri is monitoring only.

use crate::backend::{Error, Printer, PrinterState};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch, Mutex};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};

const DEADLINE: Duration = Duration::from_secs(4);
const SEND: Duration = Duration::from_secs(2);
/// Longer than any one stalled write, so a queued command is not dropped behind it.
const RECEIPT: Duration = Duration::from_secs(5);
const ACK: Duration = Duration::from_secs(10);
const OUTCOME: Duration = Duration::from_secs(25);
const MAX_MESSAGE: usize = 1 << 20;
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const STATUS: u64 = 0;
const STOP: u64 = 130;

const WAITING: &str = "Waiting for fresh Elegoo status.";
const UNAVAILABLE: &str =
    "Elegoo connection unavailable. Check the printer's host, port, and network.";
const LOST: &str =
    "Elegoo connection lost. Reconnecting; status is not fresh until a new report arrives.";
const STALE: &str = "Elegoo status is stale. Wait for fresh reports.";
const OTHER_BOARD: &str =
    "The printer reports a different mainboard than mainboard_id. Check the configured host.";
pub const MONITORING: &str =
    "Elegoo Centauri control is not supported yet. Use the printer's screen or Elegoo's software.";
pub const RESIN_FILES: &str = "Resin job preparation and Start are not supported yet. Send jobs from a resin slicer or the printer; monitor or Stop them here.";
pub const RESIN_PAUSE: &str =
    "Print can send only Stop to Elegoo resin printers. Pause or resume on the printer.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// Elegoo Centauri Carbon FDM, from community protocol notes.
    Centauri,
    /// CBD SDCP V3 resin printers, from the vendor specification.
    Resin,
}
impl Profile {
    fn parse(profile: Option<&str>) -> Option<Self> {
        match profile {
            Some("centauri") => Some(Self::Centauri),
            Some("resin") => Some(Self::Resin),
            _ => None,
        }
    }
}

/// Status freshness, polling, keepalive, and reconnect timing.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// A status report older than this is stale.
    pub fresh: Duration,
    /// Interval between status requests (command 0).
    pub poll: Duration,
    /// Interval between text `ping` keepalives.
    pub keepalive: Duration,
    /// A connection that delivers nothing for this long is closed and reopened.
    pub silence: Duration,
    /// First reconnect delay; it doubles up to 30 seconds.
    pub backoff: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            fresh: Duration::from_secs(30),
            poll: Duration::from_secs(10),
            keepalive: Duration::from_secs(20),
            silence: Duration::from_secs(45),
            backoff: Duration::from_secs(1),
        }
    }
}

pub(crate) fn controls(printer: &crate::config::Printer) -> Vec<&'static str> {
    if printer.profile.as_deref() == Some("resin") {
        vec!["stop"]
    } else {
        Vec::new()
    }
}

pub fn validate(config: &crate::config::Printer) -> Result<(), String> {
    if Profile::parse(config.profile.as_deref()).is_none() {
        return Err("Set profile to centauri or resin for each Elegoo SDCP printer.".into());
    }
    let host = config.host.as_deref().unwrap_or_default();
    let hostname = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        && !host.starts_with(['-', '.']);
    if !hostname && host.parse::<std::net::Ipv6Addr>().is_err() {
        return Err(
            "Set host to the Elegoo printer's hostname or IP address, without a scheme or path."
                .into(),
        );
    }
    if config.port == Some(0) {
        return Err("Set a printer port between 1 and 65535.".into());
    }
    if config.mainboard_id.as_ref().is_some_and(|id| {
        id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric())
    }) {
        return Err(
            "Set mainboard_id to the printer's MainboardID: at most 64 letters and digits.".into(),
        );
    }
    if config.url.is_some()
        || config.api_key.is_some()
        || config.username.is_some()
        || config.password.is_some()
        || config.access_code.is_some()
        || config.serial.is_some()
        || config.ca_file.is_some()
        || config.cert_sha256.is_some()
        || config.ftps_port.is_some()
        || config.lan_control
        || config.resume_commissioned
        || !config.ams_mapping.is_empty()
        || config.slicer.is_some()
        || config.printer_profile.is_some()
        || config.print_profile.is_some()
        || config.filament_profile.is_some()
    {
        return Err("Set only host, profile, and optional port and mainboard_id for Elegoo SDCP printers. Print does not slice or send jobs to them, so leave slicer and slicer profiles unset.".into());
    }
    Ok(())
}

fn url(config: &crate::config::Printer, profile: Profile) -> String {
    let host = config.host.as_deref().unwrap_or_default();
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    // The resin specification serves port 3030; the Centauri notes use the default port.
    match (profile, config.port) {
        (_, Some(port)) => format!("ws://{host}:{port}/websocket"),
        (Profile::Resin, None) => format!("ws://{host}:3030/websocket"),
        (Profile::Centauri, None) => format!("ws://{host}/websocket"),
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(str::to_owned)
}
fn temperature(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && (-100.0..=1000.0).contains(t))
}
fn layers(info: Option<&Value>) -> Option<f64> {
    let info = info?;
    let current = info.get("CurrentLayer")?.as_u64()?;
    let total = info.get("TotalLayer")?.as_u64()?;
    (total > 0 && current <= total).then_some(current as f64 / total as f64)
}

/// The resin print substate names from the SDCP V3 `PrintInfo.Status` enumeration.
fn resin_substate(code: i64) -> Option<&'static str> {
    Some(match code {
        0 => "IDLE",
        1 => "HOMING",
        2 => "DESCENDING",
        3 => "EXPOSING",
        4 => "LIFTING",
        5 => "PAUSING",
        6 => "PAUSED",
        7 => "STOPPING",
        8 => "STOPPED",
        9 => "COMPLETED",
        10 => "FILE_CHECKING",
        _ => return None,
    })
}
fn resin_error(code: i64) -> &'static str {
    match code {
        1 => "file MD5 check failed",
        2 => "file read failed",
        3 => "resolution mismatch",
        4 => "format mismatch",
        5 => "machine model mismatch",
        _ => "unknown error",
    }
}
/// Print control acknowledgement codes from the SDCP V3 specification.
fn ack_meaning(code: i64) -> String {
    match code {
        1 => "busy".into(),
        2 => "file not found".into(),
        3 => "MD5 verification failed".into(),
        4 => "file read failed".into(),
        5 => "resolution mismatch".into(),
        6 => "unrecognized file format".into(),
        7 => "machine model mismatch".into(),
        _ => format!("code {code}"),
    }
}

/// Resin state from the machine activities and print substate. A retained COMPLETED or
/// STOPPED substate never overrides an active print activity.
fn resin(status: &Value) -> (PrinterState, String) {
    let unknown = |what: String| {
        (
            PrinterState::Error,
            format!("{what}; Unrecognised resin status. Read fresh status."),
        )
    };
    let activities = status
        .get("CurrentStatus")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(Value::as_i64).collect::<Option<Vec<_>>>())
        .filter(|a| !a.is_empty() && a.iter().all(|c| (0..=4).contains(c)));
    let Some(activities) = activities else {
        return unknown("UNKNOWN ACTIVITY".into());
    };
    let info = status.get("PrintInfo");
    let code = info.and_then(|i| i.get("Status")).and_then(Value::as_i64);
    let Some((code, label)) = code.and_then(|c| resin_substate(c).map(|l| (c, l))) else {
        return unknown(match code {
            Some(code) => format!("UNKNOWN PRINT STATUS {code}"),
            None => "UNKNOWN PRINT STATUS".into(),
        });
    };
    let error = info
        .and_then(|i| i.get("ErrorNumber"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if error != 0 {
        // A retained end state does not describe a print that is active again.
        let label = match code {
            0 | 8 | 9 if activities.contains(&1) => "PRINTING",
            _ => label,
        };
        return (
            PrinterState::Error,
            format!("{label}; Error {error}: {}", resin_error(error)),
        );
    }
    if activities.contains(&1) {
        return match code {
            6 => (PrinterState::Paused, label.into()),
            0 | 8 | 9 => (PrinterState::Printing, "PRINTING".into()),
            _ => (PrinterState::Printing, label.into()),
        };
    }
    if let Some(activity) = activities.iter().find(|c| **c != 0) {
        let name = match activity {
            2 => "FILE_TRANSFERRING",
            3 => "EXPOSURE_TESTING",
            _ => "DEVICES_TESTING",
        };
        return (PrinterState::Busy, name.into());
    }
    match code {
        0 | 8 | 9 => (PrinterState::Idle, label.into()),
        _ => (
            PrinterState::Error,
            format!("{label}; The machine reports idle during an active print stage. Read fresh status."),
        ),
    }
}

/// Centauri state from `PrintInfo.Status` as observed in community notes. Resin meanings
/// never apply: 8 and 9 are preparation and start here, not stopped and completed.
fn centauri(status: &Value) -> (PrinterState, String) {
    let code = status
        .get("PrintInfo")
        .and_then(|i| i.get("Status"))
        .and_then(Value::as_i64);
    let (state, label) = match code {
        Some(0) => (PrinterState::Idle, "IDLE"),
        Some(5) => (PrinterState::Printing, "PAUSING"),
        Some(8) => (PrinterState::Printing, "PREPARING"),
        Some(9) => (PrinterState::Printing, "STARTING"),
        Some(13) => (PrinterState::Printing, "PRINTING"),
        Some(20) => (PrinterState::Printing, "RESUMING"),
        Some(10) => (PrinterState::Paused, "PAUSED"),
        Some(code) => {
            return (
                PrinterState::Error,
                format!("UNKNOWN STATUS {code}; Unrecognised Centauri status. Read fresh status."),
            )
        }
        None => {
            return (
                PrinterState::Error,
                "UNKNOWN STATUS; Unrecognised Centauri status. Read fresh status.".into(),
            )
        }
    };
    (state, label.into())
}

/// Maps one SDCP `Status` object to printer JSON, without freshness or bed clearance.
pub fn report(config: &crate::config::Printer, status: &Value) -> Printer {
    let profile = Profile::parse(config.profile.as_deref()).unwrap_or(Profile::Resin);
    let info = status.get("PrintInfo");
    let (state, mut detail) = match profile {
        Profile::Resin => resin(status),
        Profile::Centauri => centauri(status),
    };
    let active = matches!(state, PrinterState::Printing | PrinterState::Paused);
    let mut printer = Printer {
        controls: controls(config).into_iter().map(String::from).collect(),
        id: config.id.clone(),
        name: config.name.clone(),
        model: config.model.clone(),
        state,
        detail: None,
        needs_clearing: None,
        needs_clearing_reason: None,
        camera: config.camera_url.is_some(),
        job_path: None,
        job_id: text(info.and_then(|i| i.get("TaskId"))),
        job_name: text(info.and_then(|i| i.get("Filename"))),
        progress: layers(info).filter(|_| active),
        seconds_left: None,
        nozzle_temperature: None,
        slots: Vec::new(),
        bed_temperature: None,
    };
    let degrees = |label: &str, key: &str| {
        temperature(status.get(key)).map(|t| format!("; {label} {t:.0} °C"))
    };
    match profile {
        Profile::Resin => {
            // Ticks are milliseconds in the resin specification.
            let ticks = |key: &str| info.and_then(|i| i.get(key)).and_then(Value::as_u64);
            printer.seconds_left = ticks("TotalTicks")
                .zip(ticks("CurrentTicks"))
                .map(|(total, current)| total.saturating_sub(current) / 1000)
                .filter(|_| active);
            // UV LED and enclosure temperatures are not nozzle or bed temperatures.
            detail.extend(degrees("UV LED", "TempOfUVLED"));
            detail.extend(degrees("box", "TempOfBox"));
        }
        Profile::Centauri => {
            // Tick units are undocumented for Centauri, so time left stays unavailable.
            printer.nozzle_temperature = temperature(status.get("TempOfNozzle"));
            printer.bed_temperature = temperature(status.get("TempOfHotbed"));
            detail.extend(degrees("box", "TempOfBox"));
        }
    }
    printer.detail = Some(detail);
    printer
}

#[derive(Clone)]
struct Telemetry {
    connected: bool,
    generation: u64,
    status: Option<Value>,
    received: Option<Instant>,
    mainboard: Option<String>,
    brand: String,
    reason: &'static str,
    changed: bool,
    observed: Option<Value>,
}
#[derive(Clone)]
enum Inbound {
    Response {
        request: String,
        mainboard: String,
        cmd: u64,
        ack: Option<i64>,
    },
    Disconnected(u64),
}
struct Outgoing {
    writing: std::sync::Arc<std::sync::atomic::AtomicBool>,
    budget: Option<crate::stop_deadline::Budget>,
    text: String,
    generation: u64,
    stop_identity: Option<Value>,
    sent: oneshot::Sender<Result<(), Error>>,
}
struct Link {
    url: String,
    profile: Profile,
    expected: Option<String>,
    timing: Timing,
    state: watch::Sender<Telemetry>,
    replies: broadcast::Sender<Inbound>,
}

pub struct Client {
    config: crate::config::Printer,
    profile: Profile,
    timing: Timing,
    state: watch::Sender<Telemetry>,
    replies: broadcast::Sender<Inbound>,
    commands: mpsc::Sender<Outgoing>,
    command_rx: Mutex<Option<mpsc::Receiver<Outgoing>>>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    closed: std::sync::atomic::AtomicBool,
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Some(task) = self.worker.get_mut().take() {
            task.abort();
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn not_sent(message: &str) -> Error {
    Error::NotSent(message.into())
}
fn refuse(message: &str) -> Error {
    Error::Refused(message.into())
}
/// The SDCP request envelope. Resin follows the vendor specification; Centauri follows the
/// requests shown in its protocol notes, which carry no topic.
fn envelope(profile: Profile, cmd: u64, request: &str, mainboard: &str, brand: &str) -> Value {
    // From is 0 (local network client) in the specification; the notes' requests use 1.
    let from = match profile {
        Profile::Resin => 0,
        Profile::Centauri => 1,
    };
    let data = json!({
        "Cmd": cmd,
        "Data": {},
        "RequestID": request,
        "MainboardID": mainboard,
        "TimeStamp": now(),
        "From": from,
    });
    match profile {
        Profile::Resin => json!({
            "Id": brand,
            "Data": data,
            "Topic": format!("sdcp/request/{mainboard}"),
        }),
        Profile::Centauri => json!({"Id": brand, "Data": data}),
    }
}

impl Client {
    /// No vendor disconnect command is documented; closing the worker closes its socket.
    pub async fn shutdown(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut worker = self.worker.lock().await;
        if let Some(task) = worker.take() {
            task.abort();
            let _ = task.await;
        }
        self.state.send_modify(|t| {
            t.connected = false;
            t.received = None;
            t.reason = UNAVAILABLE;
        });
    }

    pub fn new(config: crate::config::Printer) -> Result<Self, String> {
        validate(&config)?;
        let profile = Profile::parse(config.profile.as_deref())
            .ok_or("Set profile to centauri or resin for each Elegoo SDCP printer.")?;
        let (state, _) = watch::channel(Telemetry {
            connected: false,
            generation: 0,
            status: None,
            received: None,
            mainboard: config.mainboard_id.clone(),
            brand: String::new(),
            reason: WAITING,
            changed: false,
            observed: None,
        });
        let (replies, _) = broadcast::channel(64);
        let (commands, command_rx) = mpsc::channel(4);
        Ok(Self {
            config,
            profile,
            timing: Timing::default(),
            state,
            replies,
            commands,
            command_rx: Mutex::new(Some(command_rx)),
            worker: Mutex::new(None),
            closed: std::sync::atomic::AtomicBool::new(false),
        })
    }
    /// Replaces the timing before the first status read, for simulated printers.
    pub fn with_timing(mut self, timing: Timing) -> Self {
        let bound = |d: Duration| d.clamp(Duration::from_millis(10), Duration::from_secs(3600));
        self.timing = Timing {
            fresh: bound(timing.fresh),
            poll: bound(timing.poll),
            keepalive: bound(timing.keepalive),
            silence: bound(timing.silence),
            backoff: bound(timing.backoff),
        };
        self
    }
    pub fn profile(&self) -> Profile {
        self.profile
    }
    async fn begin(&self) {
        let mut worker = self.worker.lock().await;
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if worker.is_none() {
            let Some(commands) = self.command_rx.lock().await.take() else {
                return;
            };
            let link = Link {
                url: url(&self.config, self.profile),
                profile: self.profile,
                expected: self.config.mainboard_id.clone(),
                timing: self.timing,
                state: self.state.clone(),
                replies: self.replies.clone(),
            };
            *worker = Some(tokio::spawn(run(link, commands)));
        }
    }
    fn live(&self, t: &Telemetry) -> bool {
        t.connected
            && t.status.is_some()
            && t.received.is_some_and(|r| r.elapsed() < self.timing.fresh)
    }
    fn printer(&self, t: &Telemetry) -> Printer {
        match t.status.as_ref().filter(|_| self.live(t)) {
            Some(status) => {
                let mut printer = report(&self.config, status);
                printer.needs_clearing = Some(t.changed);
                printer
            }
            None => self.offline(if t.connected && t.status.is_some() {
                STALE
            } else {
                t.reason
            }),
        }
    }
    fn offline(&self, reason: &str) -> Printer {
        Printer {
            controls: controls(&self.config)
                .into_iter()
                .map(String::from)
                .collect(),
            id: self.config.id.clone(),
            name: self.config.name.clone(),
            model: self.config.model.clone(),
            state: PrinterState::Offline,
            detail: Some(reason.into()),
            needs_clearing: None,
            needs_clearing_reason: None,
            camera: self.config.camera_url.is_some(),
            job_path: None,
            job_id: None,
            job_name: None,
            progress: None,
            seconds_left: None,
            nozzle_temperature: None,
            slots: Vec::new(),
            bed_temperature: None,
        }
    }
    /// Fresh status, waiting briefly for the first report on a new connection.
    pub async fn snapshot(&self) -> Printer {
        self.begin().await;
        let mut rx = self.state.subscribe();
        let _ = tokio::time::timeout(DEADLINE, async {
            loop {
                {
                    let t = rx.borrow_and_update();
                    if self.live(&t)
                        || (!t.connected && t.reason != WAITING)
                        || t.reason == OTHER_BOARD
                    {
                        break;
                    }
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        let t = rx.borrow().clone();
        self.printer(&t)
    }
    pub fn acknowledge(&self) {
        self.state.send_modify(|t| t.changed = false);
    }
    /// Centauri accepts no machine action at all.
    pub fn check_control(&self) -> Result<(), Error> {
        if controls(&self.config).contains(&"stop") {
            Ok(())
        } else {
            Err(not_sent(MONITORING))
        }
    }
    /// Why preparation, Start, pause, resume, and cancel are unavailable.
    pub fn refusal(&self, action: &str) -> Error {
        match (self.profile, action) {
            (Profile::Centauri, _) => not_sent(MONITORING),
            (Profile::Resin, "pause" | "resume") => not_sent(RESIN_PAUSE),
            (Profile::Resin, _) => not_sent(RESIN_FILES),
        }
    }

    /// Sends Stop (command 130) once for the confirmed live task and waits for STOPPED.
    pub async fn stop(&self, identity: &str, name: &str) -> Result<(), Error> {
        self.check_control()?;
        self.begin().await;
        let t = self.state.borrow().clone();
        let live = self.printer(&t);
        if !self.live(&t)
            || live.job_id.as_deref() != Some(identity)
            || live.job_name.as_deref().unwrap_or_default() != name
            || !live.has_live_job()
        {
            return Err(Error::NotSent(
                "The live job changed. Confirm Stop again.".into(),
            ));
        }
        let mainboard = t.mainboard.clone().ok_or_else(|| {
            Error::NotSent("Printer identity is unknown. Read fresh status before Stop.".into())
        })?;
        let mut rx = self.state.subscribe();
        self.command(STOP, "Stop", &mainboard, &t).await?;
        log_line!("Stop is pending. Waiting for fresh status; do not repeat the command.");
        let deadline = Instant::now() + OUTCOME;
        loop {
            {
                let t = rx.borrow_and_update();
                if let Some(status) = t.status.as_ref().filter(|_| self.live(&t)) {
                    let info = status.get("PrintInfo");
                    let task = text(info.and_then(|i| i.get("TaskId")));
                    let file = text(info.and_then(|i| i.get("Filename")));
                    if task.as_deref().is_some_and(|task| task != identity) {
                        return Err(refuse(
                            "Live job changed while Stop was pending. Read fresh status.",
                        ));
                    }
                    let same = task.as_deref() == Some(identity)
                        || task.is_none() && file.as_deref() == Some(name);
                    let printing = status
                        .get("CurrentStatus")
                        .and_then(Value::as_array)
                        .is_none_or(|a| a.iter().any(|c| c.as_i64() != Some(0)));
                    let code = info.and_then(|i| i.get("Status")).and_then(Value::as_i64);
                    if same && !printing && code == Some(8) {
                        return Ok(());
                    }
                    if same && !printing && code == Some(9) {
                        return Err(refuse(
                            "The job completed before Stop was confirmed. Read fresh status.",
                        ));
                    }
                }
            }
            match tokio::time::timeout_at(deadline, rx.changed()).await {
                Ok(Ok(())) => {}
                _ => {
                    return Err(refuse(
                        "Stop is not confirmed after waiting. Read fresh status; do not repeat the command.",
                    ))
                }
            }
        }
    }

    /// Sends one request on the current connection and waits for its acknowledgement.
    /// Nothing is ever resent, including after a reconnect.
    async fn command(
        &self,
        cmd: u64,
        label: &str,
        mainboard: &str,
        t: &Telemetry,
    ) -> Result<(), Error> {
        let request = crate::new_job_id().map_err(Error::Failed)?;
        let text = envelope(self.profile, cmd, &request, mainboard, &t.brand).to_string();
        let mut replies = self.replies.subscribe();
        let (sent, done) = oneshot::channel();
        let writing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.commands
            .try_send(Outgoing {
                writing: writing.clone(),
                budget: crate::stop_deadline::current(),
                text,
                generation: t.generation,
                stop_identity: (cmd == STOP).then(|| execution(t)),
                sent,
            })
            .map_err(|_| Error::Unavailable)?;
        tokio::time::timeout(RECEIPT, done)
            .await
            .map_err(|_| {
                if writing.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    refuse("The command send was not confirmed. It may have reached the printer and will not be resent; read fresh status.")
                } else {
                    not_sent("Elegoo connection unavailable before the command was sent. Read fresh status and confirm again.")
                }
            })?
            .map_err(|_| Error::Unavailable)??;
        let lost = || {
            Error::Refused(format!(
                "{label} reply was lost. It was sent once and will not be resent; read fresh status before another action."
            ))
        };
        let ack = tokio::time::timeout(ACK, async {
            loop {
                match replies.recv().await {
                    Ok(Inbound::Response {
                        request: id,
                        mainboard: board,
                        cmd: code,
                        ack,
                    }) if id == request && board == mainboard && code == cmd => return Ok(ack),
                    Ok(Inbound::Disconnected(generation))
                        if generation != self.state.borrow().generation =>
                    {
                        continue
                    }
                    Ok(Inbound::Disconnected(_)) | Err(broadcast::error::RecvError::Closed) => {
                        return Err(lost())
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| lost())??;
        match ack {
            Some(0) => Ok(()),
            Some(code) => Err(Error::Refused(format!(
                "The printer refused {label}: {}. Read fresh status before another action.",
                ack_meaning(code)
            ))),
            None => Err(lost()),
        }
    }
}

/// One connection at a time; after any reconnect, status stays unavailable until a new report.
async fn run(link: Link, commands: mpsc::Receiver<Outgoing>) {
    run_pending(link, commands, std::collections::VecDeque::new()).await;
}

async fn run_pending(
    link: Link,
    mut commands: mpsc::Receiver<Outgoing>,
    mut pending: std::collections::VecDeque<Outgoing>,
) {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let mut backoff = link.timing.backoff;
    loop {
        let attempt = tokio::time::timeout(
            DEADLINE,
            tokio_tungstenite::connect_async_with_config(link.url.as_str(), Some(config), true),
        )
        .await;
        if let Ok(Ok((socket, _))) = attempt {
            if serve_pending(&link, socket, &mut commands, &mut pending).await {
                backoff = link.timing.backoff;
            }
            let _ = link
                .replies
                .send(Inbound::Disconnected(link.state.borrow().generation));
            // A reconnect withdraws clearance and freshness even between status reads.
            link.state.send_modify(|t| {
                t.connected = false;
                t.status = None;
                t.received = None;
                t.changed = true;
                t.reason = LOST;
            });
        } else {
            link.state.send_modify(|t| {
                t.connected = false;
                if t.reason == WAITING {
                    t.reason = UNAVAILABLE;
                }
            });
        }
        retain_unsent_stops(&mut commands, &mut pending);
        // The original five-second receipt includes the failed connection's write.
        // Retained Stops need the remaining time for connecting and fresh status,
        // not exponential backoff. The previous socket has already been dropped.
        // A short floor still keeps a refusing printer from being flooded.
        tokio::time::sleep(if pending.is_empty() {
            backoff
        } else {
            Duration::from_millis(100)
        })
        .await;
        backoff = backoff.saturating_mul(2).min(MAX_BACKOFF);
    }
}

fn retain_unsent_stops(
    commands: &mut mpsc::Receiver<Outgoing>,
    pending: &mut std::collections::VecDeque<Outgoing>,
) {
    while let Ok(command) = commands.try_recv() {
        if command.stop_identity.is_some() && !command.sent.is_closed() && pending.len() < 4 {
            pending.push_back(command);
            continue;
        }
        let _ = command.sent.send(Err(not_sent(
        "The printer connection was lost before the command was sent. It was not sent; read fresh status.",
        )));
    }
    pending.retain(|command| !command.sent.is_closed());
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

// A stalled poll or keepalive must not monopolize the one allowed connection.
// On timeout the caller drops the socket; partially written frames are never retried.
async fn send(socket: &mut Socket, message: Message) -> Result<(), Error> {
    tokio::time::timeout(SEND, socket.send(message))
        .await
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::Unavailable)
}

/// Returns whether the connection delivered a status report.
fn execution(t: &Telemetry) -> Value {
    json!([
        t.mainboard,
        t.status
            .as_ref()
            .and_then(|s| s.pointer("/PrintInfo/TaskId")),
        t.status
            .as_ref()
            .and_then(|s| s.pointer("/PrintInfo/Filename"))
    ])
}

#[cfg(test)]
async fn serve(link: &Link, socket: Socket, commands: &mut mpsc::Receiver<Outgoing>) -> bool {
    serve_pending(
        link,
        socket,
        commands,
        &mut std::collections::VecDeque::new(),
    )
    .await
}

async fn serve_pending(
    link: &Link,
    mut socket: Socket,
    commands: &mut mpsc::Receiver<Outgoing>,
    pending: &mut std::collections::VecDeque<Outgoing>,
) -> bool {
    let mut generation = 0;
    link.state.send_modify(|t| {
        t.generation = t.generation.wrapping_add(1);
        generation = t.generation;
        t.connected = true;
        t.status = None;
        t.received = None;
    });
    let mut poll = tokio::time::interval(link.timing.poll);
    let mut keepalive = tokio::time::interval_at(
        Instant::now() + link.timing.keepalive,
        link.timing.keepalive,
    );
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    let mut reported = false;
    loop {
        tokio::select! {
            frame = socket.next() => match frame {
                Some(Ok(Message::Text(frame))) => {
                    heard = Instant::now();
                    reported |= receive(link, frame.as_str());
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return reported,
                Some(Ok(_)) => heard = Instant::now(),
            },
            Some(command) = async {
                if !pending.is_empty() {
                    let fresh = link.state.borrow().received.is_some_and(|r| r.elapsed() < link.timing.fresh);
                    if fresh {
                        return pending.pop_front();
                    }
                }
                commands.recv().await
            } => {
                // A caller that timed out must not leave a command for a later connection.
                if command.sent.is_closed() {
                    continue;
                }
                let current = {
                    let t = link.state.borrow();
                    t.connected
                        && t.generation == generation
                        && (command.generation == generation
                            || command.stop_identity.as_ref().is_some_and(|id| *id == execution(&t)))
                        && t.received.is_some_and(|r| r.elapsed() < link.timing.fresh)
                };
                if !current {
                    let _ = command.sent.send(Err(Error::NotSent("The printer connection changed after you confirmed. Nothing was sent; read fresh status and confirm again.".into())));
                    continue;
                }
                if let Some(budget) = &command.budget {
                    if let Err(error) = budget.sending() {
                        let _ = command.sent.send(Err(error));
                        continue;
                    }
                }
                // Claim the write against a caller timing out on another runtime thread.
                    if command.writing.swap(true, std::sync::atomic::Ordering::SeqCst) { continue; }
                if send(&mut socket, Message::text(command.text)).await.is_err() {
                    let _ = command.sent.send(Err(refuse(
                        "The connection failed while sending the command. It may have reached the printer and will not be resent; read fresh status.",
                    )));
                    return reported;
                }
                let _ = command.sent.send(Ok(()));
            }
            _ = poll.tick() => {
                let (mainboard, brand) = {
                    let t = link.state.borrow();
                    (t.mainboard.clone().unwrap_or_default(), t.brand.clone())
                };
                let request = crate::new_job_id().unwrap_or_default();
                let message = envelope(link.profile, STATUS, &request, &mainboard, &brand);
                if send(&mut socket, Message::text(message.to_string())).await.is_err() {
                    return reported;
                }
            }
            _ = keepalive.tick() => {
                if send(&mut socket, Message::text("ping")).await.is_err() {
                    return reported;
                }
            }
            () = tokio::time::sleep_until(heard + link.timing.silence) => return reported,
        }
    }
}

/// Handles one text frame and returns whether it was an accepted status report.
fn receive(link: &Link, frame: &str) -> bool {
    if frame == "pong" {
        return false;
    }
    let Ok(message) = serde_json::from_str::<Value>(frame) else {
        return false;
    };
    let topic = message
        .get("Topic")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(status) = message.get("Status").filter(|s| s.is_object()) {
        if !topic.is_empty() && !topic.starts_with("sdcp/status/") {
            return false;
        }
        let board = text(message.get("MainboardID"));
        if link.expected.is_some() && board != link.expected {
            link.state.send_modify(|t| t.reason = OTHER_BOARD);
            return false;
        }
        let info = status.get("PrintInfo");
        let observed = json!([
            status.get("CurrentStatus"),
            info.and_then(|i| i.get("Status")),
            info.and_then(|i| i.get("TaskId")),
            info.and_then(|i| i.get("Filename")),
            info.and_then(|i| i.get("ErrorNumber")),
        ]);
        link.state.send_modify(|t| {
            if t.observed.as_ref().is_some_and(|old| old != &observed) {
                t.changed = true;
            }
            t.observed = Some(observed);
            if board.is_some() {
                t.mainboard = board;
            }
            t.status = Some(status.clone());
            t.received = Some(Instant::now());
        });
        return true;
    }
    let Some(data) = message.get("Data") else {
        return false;
    };
    let (Some(request), Some(cmd)) = (
        text(data.get("RequestID")),
        data.get("Cmd").and_then(Value::as_u64),
    ) else {
        return false;
    };
    if !topic.is_empty() && !topic.starts_with("sdcp/response/") {
        return false;
    }
    if let Some(brand) = text(message.get("Id")).filter(|b| b.len() <= 64) {
        link.state.send_if_modified(|t| {
            let changed = t.brand != brand;
            t.brand = brand;
            changed
        });
    }
    let _ = link.replies.send(Inbound::Response {
        request,
        mainboard: text(data.get("MainboardID")).unwrap_or_default(),
        cmd,
        ack: data
            .get("Data")
            .and_then(|d| d.get("Ack"))
            .and_then(Value::as_i64),
    });
    false
}

// Exercise the actual frame router with local channels only; never start a worker.
#[doc(hidden)]
pub fn fuzz_envelope(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let Ok(frame) = std::str::from_utf8(data) else {
        return;
    };
    for expected in [None, Some("synthetic-board".to_owned())] {
        let (state, _) = watch::channel(Telemetry {
            connected: false,
            generation: 0,
            status: None,
            received: None,
            mainboard: None,
            brand: String::new(),
            reason: WAITING,
            changed: false,
            observed: None,
        });
        let (replies, mut receiver) = broadcast::channel(4);
        let link = Link {
            url: String::new(),
            profile: Profile::Resin,
            expected,
            timing: Timing::default(),
            state,
            replies,
        };
        let _ = receive(&link, frame);
        if let Ok(Inbound::Response { ack: Some(ack), .. }) = receiver.try_recv() {
            let _ = ack_meaning(ack);
        }
    }
}

#[cfg(test)]
mod state_mapping_coverage {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use serde_json::json;
    #[test]
    fn frames_filter_topics_boards_and_route_acknowledgements() {
        let (state, _) = watch::channel(Telemetry {
            connected: true,
            generation: 1,
            status: None,
            received: None,
            mainboard: None,
            brand: String::new(),
            reason: WAITING,
            changed: false,
            observed: None,
        });
        let (replies, mut receiver) = broadcast::channel(8);
        let link = Link {
            url: String::new(),
            profile: Profile::Resin,
            expected: Some("board".into()),
            timing: Timing::default(),
            state,
            replies,
        };
        for frame in [
            "pong",
            "{",
            "{}",
            r#"{"Data":{}}"#,
            r#"{"Topic":"wrong","Status":{}}"#,
            r#"{"Topic":"wrong","Data":{"RequestID":"r","Cmd":130}}"#,
        ] {
            assert!(!receive(&link, frame));
        }
        assert!(receiver.try_recv().is_err());
        assert!(link.state.borrow().status.is_none());
        assert!(!receive(&link, r#"{"MainboardID":"other","Status":{}}"#));
        assert_eq!(link.state.borrow().reason, OTHER_BOARD);
        assert!(link.state.borrow().status.is_none());
        assert!(receive(
            &link,
            r#"{"MainboardID":"board","Status":{"CurrentStatus":[0]}}"#
        ));
        assert!(!link.state.borrow().changed);
        assert!(receive(
            &link,
            r#"{"MainboardID":"board","Status":{"CurrentStatus":[1]}}"#
        ));
        assert!(link.state.borrow().changed);
        assert!(!receive(
            &link,
            r#"{"Id":"brand","Data":{"RequestID":"r","Cmd":130,"MainboardID":"board","Data":{"Ack":7}}}"#
        ));
        assert_eq!(link.state.borrow().brand, "brand");
        match receiver.try_recv().unwrap() {
            Inbound::Response {
                request,
                mainboard,
                cmd,
                ack,
            } => {
                assert_eq!(
                    (request.as_str(), mainboard.as_str(), cmd, ack),
                    ("r", "board", 130, Some(7))
                );
            }
            Inbound::Disconnected(_) => panic!("unexpected disconnect"),
        }
        for (code, message) in [
            (1, "busy"),
            (2, "file not found"),
            (3, "MD5 verification failed"),
            (4, "file read failed"),
            (5, "resolution mismatch"),
            (6, "unrecognized file format"),
            (7, "machine model mismatch"),
            (99, "code 99"),
        ] {
            assert_eq!(ack_meaning(code), message);
        }
    }

    #[test]
    fn synthetic_state_branches() {
        for code in 0..=10 {
            for activity in 0..=4 {
                let reply = json!({"CurrentStatus":[activity],"PrintInfo":{"Status":code}});
                let expected = if activity == 1 {
                    if code == 6 {
                        PrinterState::Paused
                    } else {
                        PrinterState::Printing
                    }
                } else if activity != 0 {
                    PrinterState::Busy
                } else if [0, 8, 9].contains(&code) {
                    PrinterState::Idle
                } else {
                    PrinterState::Error
                };
                assert_eq!(resin(&reply).0, expected, "{reply}");
            }
        }
        for reply in [
            json!({}),
            json!({"CurrentStatus":[]}),
            json!({"CurrentStatus":[5]}),
            json!({"CurrentStatus":["bad"]}),
            json!({"CurrentStatus":[0]}),
            json!({"CurrentStatus":[0],"PrintInfo":{"Status":99}}),
        ] {
            assert_eq!(resin(&reply).0, PrinterState::Error);
        }
        for error in 1..=6 {
            assert_eq!(
                resin(&json!({"CurrentStatus":[1],"PrintInfo":{"Status":6,"ErrorNumber":error}})).0,
                PrinterState::Error
            );
        }
        for (code, expected) in [
            (0, PrinterState::Idle),
            (5, PrinterState::Printing),
            (8, PrinterState::Printing),
            (9, PrinterState::Printing),
            (13, PrinterState::Printing),
            (20, PrinterState::Printing),
            (10, PrinterState::Paused),
            (99, PrinterState::Error),
        ] {
            assert_eq!(centauri(&json!({"PrintInfo":{"Status":code}})).0, expected);
        }
        assert_eq!(centauri(&json!({})).0, PrinterState::Error);
        for value in [json!("unknown"), json!(""), json!(null), json!(true)] {
            assert_eq!(
                centauri(&json!({"PrintInfo":{"Status":value}})).0,
                PrinterState::Error
            );
            assert_eq!(
                resin(&json!({"CurrentStatus":[0],"PrintInfo":{"Status":value}})).0,
                PrinterState::Error
            );
        }
    }
}

#[cfg(test)]
mod listed_envelopes {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[tokio::test]
    async fn default_urls_and_closed_worker() {
        let mut p = crate::config::Printer {
            kind: Some("elegoo-sdcp".into()),
            host: Some("::1".into()),
            profile: Some("resin".into()),
            ..Default::default()
        };
        assert_eq!(url(&p, Profile::Resin), "ws://[::1]:3030/websocket");
        assert_eq!(url(&p, Profile::Centauri), "ws://[::1]/websocket");
        p.port = Some(3031);
        assert_eq!(url(&p, Profile::Resin), "ws://[::1]:3031/websocket");
        let c = Client::new(p).unwrap();
        assert_eq!(c.profile(), Profile::Resin);
        c.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        c.begin().await;
        assert!(c.worker.lock().await.is_none());
    }
    #[test]
    fn public_envelope_adapter_handles_bounds_and_acknowledgements() {
        fuzz_envelope(&vec![b' '; 65_537]);
        fuzz_envelope(&[255]);
        fuzz_envelope(b"{");
        fuzz_envelope(br#"{"MainboardID":"synthetic-board","Status":{"CurrentStatus":[0]}}"#);
        fuzz_envelope(br#"{"Data":{"MainboardID":"synthetic-board","RequestID":"r","Cmd":130,"Data":{"Ack":0}}}"#);
        // The adapter dispatches to the same acknowledgement mapping as the worker.
        assert_eq!(ack_meaning(1), "busy");
    }
}

#[cfg(test)]
mod command_delivery_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn client() -> Client {
        Client::new(crate::config::Printer {
            kind: Some("elegoo-sdcp".into()),
            host: Some("127.0.0.1".into()),
            profile: Some("resin".into()),
            ..Default::default()
        })
        .unwrap()
    }

    #[tokio::test]
    async fn failed_connection_drains_command_without_sending() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        // Hold the listener open but reject the WebSocket handshake on the test socket.
        let rejecting = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            drop(tcp);
        });
        let c = client();
        let rx = c.command_rx.lock().await.take().unwrap();
        let link = Link {
            url: format!("ws://{address}"),
            profile: Profile::Resin,
            expected: None,
            timing: Timing::default(),
            state: c.state.clone(),
            replies: c.replies.clone(),
        };
        let (sent, done) = oneshot::channel();
        c.commands
            .send(Outgoing {
                writing: Default::default(),
                budget: crate::stop_deadline::current(),
                text: "must not be sent".into(),
                generation: 0,
                stop_identity: None,
                sent,
            })
            .await
            .unwrap();
        let worker = tokio::spawn(run(link, rx));
        let result = tokio::time::timeout(Duration::from_secs(30), done)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(result, Err(Error::NotSent(message)) if message == "The printer connection was lost before the command was sent. It was not sent; read fresh status.")
        );
        assert!(!c.state.borrow().connected);
        worker.abort();
        let _ = worker.await;
        rejecting.await.unwrap();
    }

    #[tokio::test]
    async fn stop_connection_failures_are_not_sent_and_status_stays_offline() {
        // Each case owns its client and link, so the real receipt deadlines overlap.
        let case = |failure: &'static str| async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let url = match failure {
                "dns" => "ws://[invalid]:1".to_owned(),
                "tls" => format!("wss://{address}"),
                _ => format!("ws://{address}"),
            };
            let rejecting = if failure == "tls" {
                Some(tokio::spawn(async move {
                    use tokio::io::AsyncReadExt;
                    let (mut tcp, _) = listener.accept().await.unwrap();
                    let mut bytes = [0; 4096];
                    let _ = tcp.read(&mut bytes).await;
                }))
            } else {
                drop(listener);
                None
            };
            let c = client();
            let rx = c.command_rx.lock().await.take().unwrap();
            let link = Link {
                url,
                profile: Profile::Resin,
                expected: None,
                timing: Timing::default(),
                state: c.state.clone(),
                replies: c.replies.clone(),
            };
            let worker = tokio::spawn(run(link, rx));
            let t = c.state.borrow().clone();
            let result = c.command(STOP, "Stop", "board", &t).await;
            assert!(
                matches!(result, Err(Error::NotSent(_))),
                "{failure}: {result:?}"
            );
            assert!(!c.state.borrow().connected);
            worker.abort();
            let _ = worker.await;
            if let Some(task) = rejecting {
                task.abort();
                let _ = task.await;
            }
        };
        // "tls" binds its listener before "refused" frees a port, so it cannot reuse it.
        tokio::join!(biased; case("dns"), case("tls"), case("refused"));
    }

    // Nothing may connect, so no socket can race the paused clock, and Tokio does not
    // advance it while a DNS lookup is running.
    #[tokio::test(start_paused = true)]
    async fn reserved_dns_failure_leaves_controls_not_sent_and_status_offline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let c = client();
        let rx = c.command_rx.lock().await.take().unwrap();
        // RFC 6761 reserves .invalid. This is a valid URL that reaches DNS lookup.
        let link = Link {
            url: format!("ws://sdcp-printer.invalid:{port}"),
            profile: Profile::Resin,
            expected: None,
            timing: Timing::default(),
            state: c.state.clone(),
            replies: c.replies.clone(),
        };
        *c.worker.lock().await = Some(tokio::spawn(run(link, rx)));
        for action in ["stop", "pause", "resume"] {
            let error = if action == "stop" {
                let t = c.state.borrow().clone();
                tokio::time::timeout(
                    Duration::from_secs(60),
                    c.command(STOP, "Stop", "board", &t),
                )
                .await
                .unwrap()
                .unwrap_err()
            } else {
                c.refusal(action)
            };
            assert!(matches!(error, Error::NotSent(_)), "{action}: {error:?}");
            let reply = crate::error_reply::CliError::from(error).document();
            assert_eq!(reply.get("sent"), Some(&json!(false)), "{action}: {reply}");
            assert_eq!(c.snapshot().await.state, PrinterState::Offline, "{action}");
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        c.shutdown().await;
    }

    #[tokio::test]
    async fn dropped_send_receipt_is_unavailable_and_never_retried() {
        let c = client();
        let mut rx = c.command_rx.lock().await.take().unwrap();
        let t = c.state.borrow().clone();
        let worker = async {
            let outgoing = rx.recv().await.unwrap();
            let wire: Value = serde_json::from_str(&outgoing.text).unwrap();
            assert_eq!(wire.pointer("/Data/Cmd"), Some(&json!(STOP)));
            drop(outgoing.sent);
        };
        let (result, ()) = tokio::join!(c.command(STOP, "Stop", "board", &t), worker);
        assert!(matches!(result, Err(Error::Unavailable)));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn closed_command_queue_is_unavailable() {
        let c = client();
        drop(c.command_rx.lock().await.take());
        let t = c.state.borrow().clone();
        assert!(matches!(
            c.command(STOP, "Stop", "board", &t).await,
            Err(Error::Unavailable)
        ));
        c.begin().await;
        assert!(c.worker.lock().await.is_none());
    }

    #[tokio::test]
    async fn command_filters_unrelated_replies_and_refuses_missing_ack() {
        for ack in [None, Some(0)] {
            let c = client();
            let mut rx = c.command_rx.lock().await.take().unwrap();
            let t = c.state.borrow().clone();
            let command = c.command(STOP, "Stop", "board", &t);
            let worker = async {
                let out = rx.recv().await.unwrap();
                let wire: Value = serde_json::from_str(&out.text).unwrap();
                let request = wire
                    .get("Data")
                    .unwrap()
                    .get("RequestID")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string();
                out.sent.send(Ok(())).unwrap();
                assert!(c
                    .replies
                    .send(Inbound::Response {
                        request: "unrelated".into(),
                        mainboard: "board".into(),
                        cmd: STOP,
                        ack: Some(0),
                    })
                    .is_ok());
                assert!(c
                    .replies
                    .send(Inbound::Response {
                        request,
                        mainboard: "board".into(),
                        cmd: STOP,
                        ack,
                    })
                    .is_ok());
                assert!(rx.try_recv().is_err(), "Commands must never be resent");
            };
            let (result, ()) = tokio::join!(command, worker);
            if ack.is_some() {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().to_string(), "Stop reply was lost. It was sent once and will not be resent; read fresh status before another action.");
            }
        }
    }

    #[tokio::test]
    async fn stop_reaches_socket_while_another_ack_is_pending() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (first_tx, first_rx) = oneshot::channel();
            let (stop_tx, stop_rx) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let peer = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let mut first_tx = Some(first_tx);
                while let Some(Ok(message)) = ws.next().await {
                    if let Message::Text(text) = message {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        match value.pointer("/Data/Cmd").and_then(Value::as_u64) {
                            Some(131) => {
                                first_tx.take().unwrap().send(()).unwrap();
                            }
                            Some(STOP) => {
                                stop_tx.send(()).unwrap();
                                let _ = held.await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            });
            let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
                .await
                .unwrap();
            let c = std::sync::Arc::new(client());
            let link = Link {
                url: String::new(),
                profile: Profile::Resin,
                expected: None,
                timing: Timing::default(),
                state: c.state.clone(),
                replies: c.replies.clone(),
            };
            let mut rx = c.command_rx.lock().await.take().unwrap();
            let mut updates = c.state.subscribe();
            let serving = tokio::spawn(async move { serve(&link, socket, &mut rx).await });
            while !updates.borrow_and_update().connected {
                updates.changed().await.unwrap();
            }
            c.state.send_modify(|t| t.received = Some(Instant::now()));
            let telemetry = c.state.borrow().clone();
            let pending = tokio::spawn({
                let c = c.clone();
                let t = telemetry.clone();
                async move { c.command(131, "Synthetic", "board", &t).await }
            });
            first_rx.await.unwrap();
            let stop = tokio::spawn({
                let c = c.clone();
                async move { c.command(STOP, "Stop", "board", &telemetry).await }
            });
            stop_rx.await.unwrap();
            assert!(
                !pending.is_finished(),
                "Stop must not wait for another acknowledgement"
            );
            pending.abort();
            stop.abort();
            serving.abort();
            let _ = pending.await;
            let _ = stop.await;
            let _ = serving.await;
            release.send(()).unwrap();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Writes until the socket takes no more. One large frame is not enough everywhere:
    /// Windows accepts a whole write of any size while its send buffer has room.
    async fn fill(socket: &mut Socket) {
        loop {
            let frame = Message::Binary(vec![0; 8 << 20].into());
            match tokio::time::timeout(Duration::from_millis(500), socket.send(frame)).await {
                Ok(sent) => sent.unwrap(),
                Err(_) => return,
            }
        }
    }

    #[tokio::test]
    async fn stalled_websocket_write_has_a_deadline() {
        use tokio::io::AsyncReadExt;
        tokio::time::timeout(Duration::from_secs(30), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (drain, held) = oneshot::channel();
            let peer = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                // Do not drain until the write deadline has actually fired.
                held.await.unwrap();
                let mut bytes = Vec::new();
                // The drain only unblocks the writer; how the connection then ends is not under test.
                let _ = ws.get_mut().read_to_end(&mut bytes).await;
            });
            let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
                .await
                .unwrap();
            fill(&mut socket).await;
            assert!(send(&mut socket, Message::text("ping")).await.is_err());
            drop(socket);
            drain.send(()).unwrap();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    // Fill the loopback send buffer first. The following keepalive uses the production
    // write deadline, without relying on OS buffer sizes.
    async fn stop_behind_keepalive(expire: bool, changed: bool) {
        use tokio::io::AsyncReadExt;
        tokio::time::timeout(Duration::from_secs(30), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let report = json!({"MainboardID":"board","Status":{
                "CurrentStatus":[1],"PrintInfo":{"TaskId":"task","Filename":"job.ctb","Status":3}
            }})
            .to_string();
            let peer_report = if changed { report.replace("task", "another-task") } else { report.clone() };
            let (drain, held) = oneshot::channel();
            let peer = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut first = tokio_tungstenite::accept_async(tcp).await.unwrap();
                held.await.unwrap();
                // Drain the incomplete synthetic frame before accepting the replacement.
                let mut bytes = Vec::new();
                // The drain only unblocks the writer; how the connection then ends is not under test.
                let _ = first.get_mut().read_to_end(&mut bytes).await;
                drop(first);
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                ws.send(Message::text(peer_report)).await.unwrap();
                let deadline = Instant::now() + Duration::from_secs(1);
                let mut stops = 0;
                while let Ok(Some(Ok(frame))) = tokio::time::timeout_at(deadline, ws.next()).await {
                    if let Message::Text(text) = frame {
                        if text == "ping" {
                            continue;
                        }
                        let value: Value = serde_json::from_str(&text).unwrap();
                        if value.pointer("/Data/Cmd") == Some(&json!(STOP)) {
                            stops += 1;
                            ws.send(Message::text(
                                json!({"Data":{
                                    "MainboardID":"board","Cmd":STOP,
                                    "RequestID":value.pointer("/Data/RequestID").unwrap(),
                                    "Data":{"Ack":0}
                                }})
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        }
                    }
                }
                assert_eq!(stops, usize::from(!expire && !changed));
                ws.close(None).await.unwrap();
            });
            let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
                .await
                .unwrap();
            fill(&mut socket).await;
            let c = std::sync::Arc::new(client());
            let link = Link {
                url: format!("ws://{address}"),
                profile: Profile::Resin,
                expected: None,
                timing: Timing {
                    backoff: Duration::from_millis(10),
                    ..Timing::default()
                },
                state: c.state.clone(),
                replies: c.replies.clone(),
            };
            c.state.send_modify(|t| {
                t.connected = true;
                t.generation = 1;
            });
            assert!(receive(&link, &report));
            let t = c.state.borrow().clone();
            let mut rx = c.command_rx.lock().await.take().unwrap();
            let writing = tokio::spawn(async move {
                assert!(send(&mut socket, Message::text("ping")).await.is_err());
                drop(socket);
            });
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!writing.is_finished(), "Keepalive must still be stalled");
            let started = Instant::now();
            let command = tokio::spawn({
                let c = c.clone();
                async move { c.command(STOP, "Stop", "board", &t).await }
            });
            writing.await.unwrap();
            let mut command = Some(command);
            if expire {
                assert!(command.take().unwrap().await.unwrap().is_err());
            }
            let mut pending = std::collections::VecDeque::new();
            retain_unsent_stops(&mut rx, &mut pending);
            assert_eq!(pending.len(), usize::from(!expire));
            drain.send(()).unwrap();
            let _ = c.replies.send(Inbound::Disconnected(1));
            let worker = tokio::spawn(run_pending(link, rx, pending));
            if let Some(command) = command {
                // Includes the stalled write and reconnect, not just the new socket send.
                let result = tokio::time::timeout_at(started + RECEIPT, command)
                    .await.unwrap().unwrap();
                if changed {
                    assert_eq!(result.unwrap_err().to_string(), "The printer connection changed after you confirmed. Nothing was sent; read fresh status and confirm again.");
                } else {
                    result.unwrap();
                }
            }
            peer.await.unwrap();
            worker.abort();
            let _ = worker.await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stop_queued_behind_stalled_keepalive_reaches_replacement_once() {
        stop_behind_keepalive(false, false).await;
    }

    #[tokio::test]
    async fn expired_stop_behind_stalled_keepalive_never_reaches_replacement() {
        stop_behind_keepalive(true, false).await;
    }

    #[tokio::test]
    async fn retained_stop_refuses_a_changed_execution() {
        stop_behind_keepalive(false, true).await;
    }

    // Keep the paused runtime runnable while loopback I/O completes, advancing only
    // explicitly so OS scheduling cannot consume the command's virtual deadline.
    async fn retained_stop_deadline(drops: usize, expired: bool) {
        retained_stop_after_reply(drops, expired, None).await;
    }

    async fn retained_stop_after_reply(drops: usize, expired: bool, returned: Option<bool>) {
        retained_control_after_reply(drops, expired, returned, STOP, false).await;
    }

    async fn retained_control_after_reply(
        drops: usize,
        expired: bool,
        returned: Option<bool>,
        cmd: u64,
        claimed: bool,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            for _ in 0..drops {
                let (tcp, _) = listener.accept().await.unwrap();
                let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                drop(ws);
            }
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut reported = false;
            let mut stops = 0;
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    match value.pointer("/Data/Cmd").and_then(Value::as_u64) {
                        Some(STATUS) => {
                            ws.send(Message::text(
                                json!({"MainboardID":"board","Status":{
                                    "CurrentStatus":[1],"PrintInfo":{
                                        "TaskId":"task","Filename":"job.ctb","Status":3
                                    }
                                }})
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                            reported = true;
                        }
                        Some(code) if code == cmd => {
                            assert!(reported, "Stop requires a new status reply");
                            stops += 1;
                        }
                        _ => {}
                    }
                }
            }
            assert_eq!(
                stops,
                usize::from(!expired && returned.is_none() && !claimed)
            );
        });
        let c = client();
        let link = Link {
            url: format!("ws://{address}"),
            profile: Profile::Resin,
            expected: None,
            timing: Timing::default(),
            state: c.state.clone(),
            replies: c.replies.clone(),
        };
        assert!(receive(
            &link,
            &json!({"MainboardID":"board","Status":{
                "CurrentStatus":[1],"PrintInfo":{
                    "TaskId":"task","Filename":"job.ctb","Status":3
                }
            }})
            .to_string()
        ));
        let t = c.state.borrow().clone();
        let mut rx = c.command_rx.lock().await.take().unwrap();
        let (sent, done) = oneshot::channel();
        let writing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut budget = None;
        if expired {
            let result: Result<(), Error> = crate::stop_deadline::run(async {
                budget = crate::stop_deadline::current();
                std::future::pending().await
            })
            .await;
            assert!(matches!(result, Err(Error::NotSent(_))));
        }
        let result: Result<(), Error> = crate::stop_deadline::run(async {
            if !expired {
                budget = crate::stop_deadline::current();
            }
            c.commands
                .send(Outgoing {
                    writing: writing.clone(),
                    budget,
                    text: envelope(Profile::Resin, cmd, "synthetic", "board", "").to_string(),
                    generation: t.generation,
                    stop_identity: Some(execution(&t)),
                    sent,
                })
                .await
                .unwrap();
            if let Some(timed_out) = returned {
                let error = if timed_out {
                    tokio::time::timeout(Duration::from_millis(1), std::future::pending::<()>())
                        .await
                        .unwrap_err();
                    Error::Unavailable
                } else {
                    Error::Refused("Synthetic dispatch refusal.".into())
                };
                crate::stop_deadline::dispatched();
                Err(error)
            } else {
                Ok(())
            }
        })
        .await;
        assert_eq!(result.is_err(), returned.is_some());
        if claimed {
            assert!(!writing.swap(true, std::sync::atomic::Ordering::SeqCst));
        }
        let started = Instant::now();
        let receipt =
            tokio::spawn(async move { tokio::time::timeout_at(started + RECEIPT, done).await });
        // Model the time already spent behind a stalled write before socket loss.
        tokio::time::advance(SEND).await;
        let mut pending = std::collections::VecDeque::new();
        retain_unsent_stops(&mut rx, &mut pending);
        let worker = tokio::spawn(run_pending(link, rx, pending));
        for _ in 0..250 {
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            if receipt.is_finished() {
                break;
            }
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        assert!(
            receipt.is_finished(),
            "Stop must fit inside its original receipt"
        );
        let result = receipt.await.unwrap().unwrap();
        if claimed {
            assert!(result.is_err());
        } else if expired || returned.is_some() {
            assert_eq!(
                result.unwrap().unwrap_err().to_string(),
                "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."
            );
        } else {
            result.unwrap().unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "Backoff must not delay Stop"
        );
        worker.abort();
        let _ = worker.await;
        peer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_claim_before_reconnect_sends_nothing_with_live_receipt() {
        for cmd in [STOP] {
            retained_control_after_reply(1, false, None, cmd, true).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retained_stop_after_refused_dispatch_never_sends() {
        retained_stop_after_reply(1, false, Some(false)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn retained_stop_after_timed_out_dispatch_never_sends() {
        retained_stop_after_reply(1, false, Some(true)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn retained_stop_skips_first_reconnect_backoff() {
        retained_stop_deadline(1, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn retained_stop_skips_third_reconnect_backoff() {
        retained_stop_deadline(3, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn stop_sent_before_sdcp_deadline_keeps_reply_and_outcome() {
        let clock = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut c = client();
        c.config.port = Some(listener.local_addr().unwrap().port());
        let c = std::sync::Arc::new(c);
        let (entered, received) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::text(json!({"MainboardID":"board","Status":{
                "CurrentStatus":[1],"PrintInfo":{"TaskId":"task","Filename":"job.ctb","Status":3}
            }}).to_string())).await.unwrap();
            while let Some(Ok(frame)) = ws.next().await {
                if let Message::Text(text) = frame {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.pointer("/Data/Cmd") == Some(&json!(STOP)) {
                        entered.send(()).unwrap();
                        held.await.unwrap();
                        ws.send(Message::text(json!({"Data":{
                            "MainboardID":"board","Cmd":STOP,
                            "RequestID":value.pointer("/Data/RequestID").unwrap(),"Data":{"Ack":0}
                        }}).to_string())).await.unwrap();
                        ws.send(Message::text(json!({"MainboardID":"board","Status":{
                            "CurrentStatus":[0],"PrintInfo":{"TaskId":"task","Filename":"job.ctb","Status":8}
                        }}).to_string())).await.unwrap();
                        // Drain until shutdown; a second Stop is a test failure.
                        while let Some(Ok(frame)) = ws.next().await {
                            if let Message::Text(text) = frame {
                                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                                    assert_ne!(value.pointer("/Data/Cmd"), Some(&json!(STOP)));
                                }
                            }
                        }
                        return;
                    }
                }
            }
            panic!("Stop did not reach the synthetic socket");
        });
        c.begin().await;
        for _ in 0..100_000 {
            if c.state.borrow().status.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(c.state.borrow().status.is_some());
        let stop = tokio::spawn({
            let c = c.clone();
            async move {
                crate::stop_deadline::run(async {
                    tokio::time::sleep(Duration::from_millis(3999)).await;
                    c.stop("task", "job.ctb").await
                })
                .await
            }
        });
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_millis(3999)).await;
        received.await.unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!stop.is_finished());
        release.send(()).unwrap();
        for _ in 0..100_000 {
            if stop.is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(stop.is_finished());
        stop.await.unwrap().unwrap();
        c.shutdown().await;
        peer.await.unwrap();
        clock.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn stop_sender_claim_before_deadline_is_uncertain() {
        for cmd in [STOP] {
            sender_claim_before_deadline_is_uncertain(cmd).await;
        }
    }

    async fn sender_claim_before_deadline_is_uncertain(cmd: u64) {
        let clock = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut c = client();
        c.config.port = Some(listener.local_addr().unwrap().port());
        let c = std::sync::Arc::new(c);
        let (entered, received) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::text(json!({"MainboardID":"board","Status":{
                "CurrentStatus":[1],"PrintInfo":{"TaskId":"task","Filename":"job.ctb","Status":3}
            }}).to_string())).await.unwrap();
            while let Some(Ok(frame)) = ws.next().await {
                if let Message::Text(text) = frame {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.pointer("/Data/Cmd") == Some(&json!(cmd)) {
                        entered.send(()).unwrap();
                        held.await.unwrap();
                        // Drain until shutdown; a second Stop is a test failure.
                        while let Some(Ok(frame)) = ws.next().await {
                            if let Message::Text(text) = frame {
                                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                                    assert_ne!(value.pointer("/Data/Cmd"), Some(&json!(cmd)));
                                }
                            }
                        }
                        return;
                    }
                }
            }
            panic!("Stop did not reach the synthetic socket");
        });
        c.begin().await;
        for _ in 0..100_000 {
            if c.state.borrow().status.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(c.state.borrow().status.is_some());
        let stop = tokio::spawn({
            let c = c.clone();
            async move {
                crate::stop_deadline::run(async {
                    tokio::time::sleep(Duration::from_millis(3999)).await;
                    let telemetry = c.state.borrow().clone();
                    c.command(cmd, "Control", "board", &telemetry).await
                })
                .await
            }
        });
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_millis(3999)).await;
        received.await.unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!stop.is_finished());
        release.send(()).unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        for _ in 0..100_000 {
            if stop.is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(stop.is_finished());
        assert!(matches!(stop.await.unwrap(), Err(Error::Refused(_))));
        c.shutdown().await;
        peer.await.unwrap();
        clock.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn stop_budget_expires_during_sdcp_identity_read_without_connecting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut c = client();
        c.config.host = Some("127.0.0.1".into());
        c.config.port = Some(listener.local_addr().unwrap().port());
        let held = c.worker.lock().await;
        let result = crate::stop_deadline::run(c.stop("task", "job.ctb")).await;
        assert!(
            matches!(result, Err(Error::NotSent(ref message)) if message ==
            "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(1), listener.accept())
                .await
                .is_err()
        );
        drop(held);
    }

    #[tokio::test(start_paused = true)]
    async fn retained_stop_budget_expired_before_reconnect_sends_nothing() {
        retained_stop_deadline(1, true).await;
    }

    #[tokio::test]
    async fn queued_command_expires_without_a_send_receipt() {
        let c = client();
        let mut rx = c.command_rx.lock().await.take().unwrap();
        let telemetry = c.state.borrow().clone();
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            c.command(STOP, "Stop", "synthetic-board", &telemetry),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        let outgoing = rx.recv().await.unwrap();
        assert!(
            outgoing.sent.is_closed(),
            "Expired commands must not be sent later"
        );
    }

    #[tokio::test]
    async fn websocket_refuses_old_generation_without_sending_command() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Binary(vec![1, 2, 3].into()))
                .await
                .unwrap();
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(value.get("Data").unwrap().get("Cmd").unwrap(), STATUS);
                }
            }
        });
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        let c = client();
        let link = Link {
            url: String::new(),
            profile: Profile::Resin,
            expected: None,
            timing: Timing::default(),
            state: c.state.clone(),
            replies: c.replies.clone(),
        };
        let mut rx = c.command_rx.lock().await.take().unwrap();
        let (sent, done) = oneshot::channel();
        c.commands
            .send(Outgoing {
                writing: Default::default(),
                budget: crate::stop_deadline::current(),
                text: "must not be sent".into(),
                generation: u64::MAX,
                stop_identity: None,
                sent,
            })
            .await
            .unwrap();
        let serving = tokio::spawn(async move { serve(&link, socket, &mut rx).await });
        assert_eq!(done.await.unwrap().unwrap_err().to_string(), "The printer connection changed after you confirmed. Nothing was sent; read fresh status and confirm again.");
        // A second queued command also gets refused: the first did not terminate the worker.
        let (sent, done) = oneshot::channel();
        c.commands
            .send(Outgoing {
                writing: Default::default(),
                budget: crate::stop_deadline::current(),
                text: "also must not be sent".into(),
                generation: u64::MAX,
                stop_identity: None,
                sent,
            })
            .await
            .unwrap();
        assert_eq!(done.await.unwrap().unwrap_err().to_string(), "The printer connection changed after you confirmed. Nothing was sent; read fresh status and confirm again.");
        serving.abort();
        let _ = serving.await;
        server.await.unwrap();
    }
}
