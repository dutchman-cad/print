//! App-only printer setup. No path here dispatches a machine action.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::init::{Existing, Flags};
use crate::server::Shared;

pub(crate) struct Form {
    pub(crate) path: PathBuf,
    pub(crate) restart: AtomicBool,
    removing_demo: AtomicBool,
    changing: AtomicBool,
    state: Mutex<FormState>,
    work: tokio::sync::Semaphore,
}
struct FormState {
    snapshot: Existing,
    rollback: Option<Existing>,
    message: String,
    added_name: String,
    step: Step,
}
/// What the last save did with the printer in `added_name`.
#[derive(Clone, Copy, Default)]
enum Step {
    #[default]
    Added,
    Changed,
    Removed,
}
impl Step {
    fn done(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Changed => "changed",
            Self::Removed => "removed",
        }
    }
}
impl Form {
    pub(crate) fn new(path: PathBuf) -> Result<Arc<Self>, String> {
        let snapshot = Existing::read(&path).map_err(|_| {
            "Cannot read the config safely. Check its permissions, then open Print again."
        })?;
        Ok(Arc::new(Self {
            path,
            restart: AtomicBool::new(false),
            removing_demo: AtomicBool::new(false),
            changing: AtomicBool::new(false),
            work: tokio::sync::Semaphore::new(1),
            state: Mutex::new(FormState {
                snapshot,
                rollback: None,
                message: String::new(),
                added_name: String::new(),
                step: Step::default(),
            }),
        }))
    }
    pub(crate) fn removing_demo(&self) -> bool {
        self.removing_demo.load(Ordering::SeqCst)
    }
    /// From the save of a changed or removed printer until the service has started again.
    pub(crate) fn changing(&self) -> bool {
        self.changing.load(Ordering::SeqCst)
    }
    fn settled(&self) {
        self.removing_demo.store(false, Ordering::SeqCst);
        self.changing.store(false, Ordering::SeqCst);
    }
    pub(crate) async fn recover(&self, cause: &str) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if let Some(old) = state.rollback.take() {
            state.snapshot.replace(&self.path, &old.text).map_err(|_| "The new service could not start and the config could not be restored safely. Check the config file, then open Print again.")?;
            state.snapshot = Existing::read(&self.path)
                .map_err(|_| "Cannot read the restored config. Check its permissions.")?;
            self.settled();
            let reason = if cause.contains("restore saved jobs") {
                "the saved jobs could not be loaded with its settings"
            } else if cause.contains("ports") {
                "the local listening port was unavailable"
            } else if cause.contains("config") || cause.contains("configuration") {
                "the saved config could not be loaded"
            } else {
                "the local service could not start"
            };
            state.message = format!("{} was not {} because {reason}. Your previous config was restored. Check the printer fields, saved jobs, and local service settings, then try again.", state.added_name, state.step.done());
        }
        Ok(())
    }
    pub(crate) async fn started(&self) {
        self.settled();
        let mut state = self.state.lock().await;
        if state.rollback.take().is_some() {
            let name = &state.added_name;
            state.message = match state.step {
                Step::Added => format!("Your printer was added: {name}. Print is running with it."),
                Step::Changed => format!(
                    "Your printer was changed: {name}. Print is running with the new settings."
                ),
                Step::Removed => format!("Your printer was removed: {name}. Its history stays."),
            };
        }
    }
}

// A failed save reopens preparation. A successful removal keeps it closed until restart.
struct Removing<'a>(&'a AtomicBool, bool);
impl Drop for Removing<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.store(false, Ordering::SeqCst);
        }
    }
}

fn problem(status: StatusCode, message: &str) -> Response {
    (status, message.to_owned()).into_response()
}
fn protected(headers: &HeaderMap) -> bool {
    headers
        .get("x-dutchman-print-app")
        .and_then(|v| v.to_str().ok())
        == Some("quit")
}
type Sent<T> = Result<Json<T>, JsonRejection>;
fn unreadable(status: StatusCode) -> Response {
    problem(
        status,
        "The form could not be read. Check its fields and try again.",
    )
}
/// The reader's own message can repeat what was typed, so only its status is kept.
fn read<T>(sent: Sent<T>) -> Result<T, StatusCode> {
    match sent {
        Ok(Json(input)) => Ok(input),
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(error.status()),
        Err(_) => Err(StatusCode::BAD_REQUEST),
    }
}
fn form(app: &Shared) -> Option<&Arc<Form>> {
    app.config.app.as_ref()?.printer_form.as_ref()
}
fn revision(text: &str) -> String {
    crate::safety::hash(text.as_bytes())
}
pub(crate) async fn info(State(app): State<Shared>) -> Response {
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut state = form.state.lock().await;
    if state.rollback.is_none() {
        let path = form.path.clone();
        if let Ok(Ok(snapshot)) = tokio::task::spawn_blocking(move || Existing::read(&path)).await {
            state.snapshot = snapshot;
        }
    }
    let demo = state.snapshot.config.backend.kind == "simulated";
    let printers: Vec<_> = if demo {
        Vec::new()
    } else {
        state.snapshot.config.printers.iter().map(shown).collect()
    };
    Json(serde_json::json!({"path": form.path, "revision": revision(&state.snapshot.text),
        "simulated": demo, "can_remove_simulated": demo && super::files::only_demo_printer(&state.snapshot.text) && crate::server::demo_removable(&app).await,
        "printers": printers,
        "message": state.message, "pending_restart": state.rollback.is_some()})).into_response()
}
/// What the form may show of a saved printer. Of a key, password, serial number, or code it says
/// only that there is one.
fn shown(printer: &crate::config::Printer) -> serde_json::Value {
    let saved: Vec<_> = [
        ("api_key", &printer.api_key),
        ("password", &printer.password),
        ("serial", &printer.serial),
        ("access_code", &printer.access_code),
    ]
    .into_iter()
    .filter(|(_, value)| value.is_some())
    .map(|(name, _)| name)
    .collect();
    // An address written by hand can hold a login.
    let address = printer
        .url
        .as_deref()
        .or(printer.host.as_deref())
        .filter(|address| !address.contains(['@', '?', '#', '%']))
        .unwrap_or_default();
    serde_json::json!({"id": printer.id, "name": printer.name, "kind": printer.kind,
        "address": address, "username": printer.username, "cert_sha256": printer.cert_sha256,
        "profile": printer.profile, "slug": printer.slug,
        "nozzle_diameter": printer.nozzle_diameter, "saved": saved})
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateChecks {
    enabled: bool,
}
/// Saves the page's update-check box in the config and follows it at once, without a restart.
pub(crate) async fn update_checks(
    State(app): State<Shared>,
    headers: HeaderMap,
    sent: Sent<UpdateChecks>,
) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the update setting on this app's page.",
        );
    }
    let (Some(session), Some(form)) = (&app.config.app, form(&app)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let enabled = match read(sent) {
        Ok(input) => input.enabled,
        Err(status) => {
            return problem(
                status,
                "The update setting could not be read. Reload the page and try again.",
            )
        }
    };
    let Ok(mut state) = form.state.try_lock() else {
        return problem(
            StatusCode::CONFLICT,
            "Another config change is in progress. Wait for its result.",
        );
    };
    if state.rollback.is_some() {
        return problem(StatusCode::CONFLICT, "A printer is saved for the next start. Use Restart Print, then change the update setting.");
    }
    let path = form.path.clone();
    let changed = tokio::task::spawn_blocking(move || {
        // Read again: someone may have edited the file since the page opened.
        let old = Existing::read(&path).map_err(drop)?;
        let text = super::files::with_update_checks(&old.text, enabled)?;
        if text == old.text {
            return Ok(old);
        }
        let new = old.rewritten(text).map_err(drop)?;
        old.replace(&path, &new.text).map_err(drop)?;
        Ok::<_, ()>(new)
    })
    .await;
    let Ok(Ok(snapshot)) = changed else {
        return problem(StatusCode::CONFLICT, "The update setting was not saved. Check that the config file is valid and that you can write to it, then try again.");
    };
    state.snapshot = snapshot;
    session
        .check_updates(app.config.storage.data_dir.clone(), enabled)
        .await;
    Json(session.updates.status()).into_response()
}
pub(crate) async fn find(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(_permit) = form.work.try_acquire() else {
        return problem(
            StatusCode::CONFLICT,
            "A connection check or search is already running. Wait for its result.",
        );
    };
    // No identification probes or credentials. The find command owns all network limits.
    match crate::find::run(&crate::find::Flags { seconds: crate::find::DEFAULT_SECONDS, identify: false, json: true }, Some(form.path.clone())).await {
        Ok(report) => Json(serde_json::json!({"printers": report.printers.iter().map(|p| serde_json::json!({"name": p.name, "kind": p.kind, "address": p.url.as_ref().or(p.address.as_ref())})).collect::<Vec<_>>(), "notes": report.notes})).into_response(),
        Err(_) => problem(StatusCode::BAD_GATEWAY, "Cannot search the local network. Check this computer's connection, or enter the address yourself."),
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Input {
    revision: String,
    /// The saved printer these fields change. Empty for a new one.
    id: String,
    kind: String,
    name: String,
    address: String,
    api_key: String,
    username: String,
    password: String,
    serial: String,
    access_code: String,
    cert_sha256: String,
    profile: String,
    slug: String,
    nozzle_diameter: Option<f64>,
    remove_simulated: bool,
}
fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}
static GONE: &str =
    "This printer is no longer in the config. Reload this page, then look at your printers.";
static CHANGED_ELSEWHERE: &str =
    "The config changed in the meantime. Reload this page, then try again.";
impl Input {
    /// Puts the saved keys and passwords in the fields that were left empty. They come from the
    /// config and never from the page, which does not have them.
    fn with_saved(mut self, config: &crate::config::Config) -> Result<Self, &'static str> {
        if self.id.is_empty() {
            return Ok(self);
        }
        let printer = config
            .printers
            .iter()
            .find(|printer| printer.id == self.id)
            .ok_or(GONE)?;
        if printer.kind.as_deref() != Some(self.kind.as_str()) {
            return Err("Kind: The kind of a saved printer stays. Remove this printer, then add it as the other kind.");
        }
        let keep = |field: &mut String, saved: &Option<String>| {
            if field.is_empty() {
                field.clone_from(saved.as_ref().unwrap_or(&String::new()));
            }
        };
        if self.kind == "prusalink" {
            // It takes a key, or a user with a password. What was typed now wins.
            if !self.api_key.is_empty() {
                self.username.clear();
                self.password.clear();
            } else if printer.api_key.is_some() && self.password.is_empty() {
                if !self.username.is_empty() {
                    return Err("Password: Enter the password of this user, or clear the user to keep the saved key.");
                }
                keep(&mut self.api_key, &printer.api_key);
            } else {
                keep(&mut self.password, &printer.password);
            }
        } else {
            keep(&mut self.api_key, &printer.api_key);
            keep(&mut self.password, &printer.password);
        }
        keep(&mut self.serial, &printer.serial);
        keep(&mut self.access_code, &printer.access_code);
        Ok(self)
    }
    fn flags(&self) -> Result<Flags, &'static str> {
        if self.name.trim().is_empty()
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
        {
            return Err("Name: Enter a name, for example Workshop MINI. It can have up to 256 letters and no line breaks.");
        }
        let host = matches!(
            self.kind.as_str(),
            "bambu" | "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1"
        );
        // Credentials must never be part of an address, including an escaped userinfo field.
        if self.kind != "simulated"
            && (self.address.is_empty()
                || self.address.contains(['@', '?', '#', '%'])
                || self.address.chars().any(char::is_whitespace))
        {
            return Err(
                "Address: Enter only the printer's address, for example 192.168.1.50, without a login and without ? or # parts.",
            );
        }
        Ok(Flags {
            kind: Some(self.kind.clone()),
            name: Some(self.name.clone()),
            url: (!host && self.kind != "simulated").then(|| self.address.clone()),
            host: host.then(|| self.address.clone()),
            api_key: some(&self.api_key),
            username: some(&self.username),
            password: some(&self.password),
            serial: some(&self.serial),
            access_code: some(&self.access_code),
            cert_sha256: some(&self.cert_sha256),
            profile: some(&self.profile),
            slug: some(&self.slug),
            nozzle_diameter: self.nozzle_diameter,
            slicer: (!matches!(
                self.kind.as_str(),
                "simulated" | "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1"
            ))
            .then(|| "none".into()),
            ..Flags::default()
        })
    }
    fn build(&self) -> Result<crate::init::Setup, &'static str> {
        let flags = self.flags()?;
        if matches!(self.kind.as_str(), "prusalink" | "octoprint" | "repetier")
            && self.api_key.is_empty()
            && !(self.kind == "prusalink" && !self.username.is_empty() && !self.password.is_empty())
        {
            return Err("Key: Enter the printer's key. For PrusaLink, a user with a password works instead.");
        }
        if self.kind == "bambu" {
            if self.serial.is_empty() {
                return Err("Serial: Enter the number from the printer's label or device information screen.");
            }
            if self.access_code.is_empty() {
                return Err("Access code: Enter the code from the printer's LAN settings.");
            }
            if self.cert_sha256.len() != 64
                || !self.cert_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Certificate: Enter the SHA-256 fingerprint that you checked yourself. It has 64 characters, 0 to 9 and a to f.");
            }
        }
        let needs_nozzle = matches!(self.kind.as_str(), "duet" | "duet-sbc" | "repetier");
        if self
            .nozzle_diameter
            .map_or(needs_nozzle, |v| !v.is_finite() || v <= 0.0 || v > 10.0)
        {
            return Err("Nozzle diameter: Enter the size of the installed nozzle in millimeters, for example 0.4. It must be more than 0 and at most 10.");
        }
        if self.kind == "repetier" && self.slug.is_empty() {
            return Err("Printer slug: Enter the slug from the server's printer settings.");
        }
        if self.kind == "elegoo-sdcp" && !matches!(self.profile.as_str(), "centauri" | "resin") {
            return Err("Profile: Choose Centauri Carbon or Resin.");
        }
        crate::init::build(&flags, None).map_err(|_| {
            "These settings do not fit this kind of printer. Check each field and try again."
        })
    }
}
/// Observes trust material only; the existing fingerprint reader sends no credentials.
pub(crate) async fn certificate(
    State(app): State<Shared>,
    headers: HeaderMap,
    sent: Sent<Input>,
) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(_permit) = form.work.try_acquire() else {
        return problem(
            StatusCode::CONFLICT,
            "A connection check or search is already running. Wait for its result.",
        );
    };
    let input = match read(sent) {
        Ok(input) => input,
        Err(status) => return unreadable(status),
    };
    let input = match input.with_saved(&form.state.lock().await.snapshot.config) {
        Ok(input) => input,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    if input.kind != "bambu" {
        return problem(
            StatusCode::BAD_REQUEST,
            "Kind: Only Bambu Lab printers have this certificate.",
        );
    }
    let mut flags = match input.flags() {
        Ok(flags) => flags,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    flags.cert_sha256 = None;
    let printer = crate::init::build(&flags, None).ok().and_then(|setup| {
        crate::config::Config::from_text(&setup.text, Some(&setup.id))
            .ok()?
            .printers
            .into_iter()
            .next()
    });
    let Some(printer) = printer else {
        return problem(StatusCode::BAD_REQUEST, "Enter the address, serial number, and access code first. The certificate is read with them.");
    };
    match crate::bambu::fingerprint(&printer).await {
        Ok(report) => Json(serde_json::json!({"cert_sha256": report.cert_sha256, "message": "Compare this SHA-256 fingerprint with the printer through an independent trusted source before accepting it. Reading it alone does not establish trust."})).into_response(),
        Err(_) => problem(StatusCode::BAD_GATEWAY, "Print could not read the printer's certificate. Check the address, the serial number, and that LAN mode is on."),
    }
}

/// Backends report a refused login as an offline printer whose detail names the reason.
fn login_refused(printer: &crate::backend::Printer) -> bool {
    printer.state == crate::backend::PrinterState::Offline
        && printer.detail.as_deref().is_some_and(|detail| {
            detail
                .to_ascii_lowercase()
                .contains("authentication failed")
        })
}

fn no_answer(address: &str) -> String {
    format!("Address: Nothing answered at {address}. Check that the printer is on, that it is in the same network as this computer, and that the address is right.")
}
fn no_status(address: &str) -> String {
    format!("Address: Print could not read a printer at {address}. Check that the printer is on, and that the address and the kind of printer are right.")
}
/// What one status read says, in words that tell a silent address from a wrong one.
fn status_words(input: &Input, printer: &crate::backend::Printer) -> String {
    use crate::backend::PrinterState;
    let state = match printer.state {
        PrinterState::Idle => "The printer answers. It is idle.",
        PrinterState::Printing => "The printer answers. It is printing.",
        PrinterState::Paused => "The printer answers. Its print is paused.",
        PrinterState::Attention => {
            "The printer answers. It needs attention, so look at its screen."
        }
        PrinterState::Busy => "The printer answers. It is busy.",
        PrinterState::Error => "The printer answers. It reports an error, so look at its screen.",
        PrinterState::Offline => return offline_words(&input.address, printer.detail.as_deref()),
    };
    state.to_owned()
}
fn offline_words(address: &str, detail: Option<&str>) -> String {
    let detail = detail.unwrap_or_default();
    let says = |words: &str| detail.contains(words);
    if says("connection was refused") {
        format!("Address: There is a device at {address}, but it refused the connection. Check the address and its port, and that network access is switched on in the printer's settings.")
    } else if says("host was not found") {
        format!("Address: No device with the name {address} was found. Check the spelling, or enter the IP address from the printer's network settings.")
    } else if says("timed out") {
        no_answer(address)
    } else if says("invalid JSON") || says("missing required printer telemetry") {
        format!("Address: Something answers at {address}, but not like this kind of printer. Check the address and the kind of printer.")
    } else if says("certificate") {
        format!("Address: This computer does not trust the HTTPS certificate at {address}. Install a valid certificate there, or use the printer's http address.")
    } else if detail.is_empty() || says("unavailable") {
        no_status(address)
    } else {
        format!("Address: Something answers at {address}, but it says that the printer is offline. Check that the printer is on and connected.")
    }
}

pub(crate) async fn check(
    State(app): State<Shared>,
    headers: HeaderMap,
    sent: Sent<Input>,
) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(_permit) = form.work.try_acquire() else {
        return problem(
            StatusCode::CONFLICT,
            "A connection check or search is already running. Wait for its result.",
        );
    };
    let input = match read(sent) {
        Ok(input) => input,
        Err(status) => return unreadable(status),
    };
    let input = match input.with_saved(&form.state.lock().await.snapshot.config) {
        Ok(input) => input,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    let setup = match input.build() {
        Ok(setup) => setup,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    let read = async {
        let config = crate::config::Config::from_text(&setup.text, None)
            .map_err(|_| crate::backend::Error::Unavailable)?;
        let backend: Box<dyn crate::backend::Backend> = if input.kind == "simulated" {
            Box::new(
                crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                    .map_err(|_| crate::backend::Error::Unavailable)?,
            )
        } else {
            Box::new(
                crate::printers::Printers::one_shot(config)
                    .map_err(|_| crate::backend::Error::Unavailable)?,
            )
        };
        let result = backend.printer(&setup.id).await;
        let _ = backend.shutdown().await;
        result
    };
    let result = match tokio::time::timeout(Duration::from_secs(15), read).await {
        Ok(Ok(printer)) if login_refused(&printer) => {
            Ok(Err(crate::backend::Error::Authentication))
        }
        result => result,
    };
    let checked = matches!(&result, Ok(Ok(printer)) if printer.state != crate::backend::PrinterState::Offline);
    let message = match &result {
        Ok(Ok(printer)) => status_words(&input, printer),
        Ok(Err(crate::backend::Error::Authentication)) => {
            let field = match input.kind.as_str() {
                "bambu" => "Access code",
                "duet" | "duet-sbc" => "Password",
                _ if input.api_key.is_empty() && !input.password.is_empty() => "Password",
                _ => "Key",
            };
            format!("{field}: The printer answered, but the printer refused the login. Compare this with the printer's own settings.")
        }
        // The limit of 15 seconds ran out.
        Err(_) => no_answer(&input.address),
        Ok(Err(_)) => no_status(&input.address),
    };
    Json(serde_json::json!({"message": message, "checked": checked})).into_response()
}
pub(crate) async fn save(
    State(app): State<Shared>,
    headers: HeaderMap,
    sent: Sent<Input>,
) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let input = match read(sent) {
        Ok(input) => input,
        Err(status) => return unreadable(status),
    };
    let mut state = match form.state.try_lock() {
        Ok(state) => state,
        Err(_) => {
            return problem(
                StatusCode::CONFLICT,
                "Another config change is in progress. Wait for its result.",
            )
        }
    };
    if state.rollback.is_some() {
        return problem(StatusCode::CONFLICT, WAITS_FOR_RESTART);
    }
    if input.revision != revision(&state.snapshot.text) {
        return problem(StatusCode::CONFLICT, CHANGED_ELSEWHERE);
    }
    let input = match input.with_saved(&state.snapshot.config) {
        Ok(input) => input,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    let setup = match input.build() {
        Ok(setup) => setup,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    if state.snapshot.config.printers.iter().any(|p| {
        p.id != input.id && p.name.trim().to_lowercase() == input.name.trim().to_lowercase()
    }) {
        return problem(
            StatusCode::CONFLICT,
            "Name: Another printer already has this name. Choose another one.",
        );
    }
    if !input.id.is_empty() {
        return change(&app, form, &mut state, &input, &setup.text).await;
    }
    let removes_demo =
        state.snapshot.config.backend.kind == "simulated" && input.kind != "simulated";
    let mut removing = Removing(&form.removing_demo, !removes_demo);
    if removes_demo {
        form.removing_demo.store(true, Ordering::SeqCst);
        if app
            .config
            .app
            .as_ref()
            .is_none_or(|session| session.active.load(Ordering::SeqCst) != 1)
        {
            return problem(StatusCode::CONFLICT, "An action is still in progress. Read its result before removing the simulated printer.");
        }
    }
    let text = if removes_demo {
        if !input.remove_simulated || !crate::server::demo_removable(&app).await {
            return problem(StatusCode::CONFLICT, "The simulated setup cannot be mixed with real printers in this config. Finish its jobs and select Remove the simulated printer before saving.");
        }
        if !super::files::only_demo_printer(&state.snapshot.text) {
            return problem(StatusCode::CONFLICT, "This simulated config has been customized. It cannot be replaced safely from this form. Keep it and use a separate config for your real printer.");
        }
        if !super::files::is_demo(&state.snapshot.text) {
            // Other settings are in this config too, so only its simulated printer goes.
            match in_place_of_demo(&state.snapshot, &input) {
                Some(text) => text,
                None => {
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "These fields do not produce a valid config. Check them and try again.",
                    )
                }
            }
        } else if state.snapshot.text == super::files::DEMO {
            setup.text
        } else {
            // The choice about update checks is the person's, not the demo's.
            let on = state.snapshot.config.server.app.check_for_updates;
            match super::files::with_update_checks(&setup.text, on) {
                Ok(text) => text,
                Err(()) => {
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "These fields do not produce a valid config. Check them and try again.",
                    )
                }
            }
        }
    } else {
        match crate::init::app_build(&match input.flags() { Ok(flags) => flags, Err(message) => return problem(StatusCode::BAD_REQUEST, message) }, &state.snapshot) {
            Ok(setup) => setup.text,
            Err(_) => return problem(StatusCode::BAD_REQUEST, "The printer cannot be added safely to this config. Check the kind, name, address, and existing settings."),
        }
    };
    if let Err(response) = put_in_place(form, &mut state, text, input.name, Step::Added).await {
        return *response;
    }
    removing.1 = true;
    state.message = "Your printer is saved for the next start. Use Restart Print to bring it into use. Saving does not require a successful connection check.".into();
    Json(serde_json::json!({"message": state.message, "saved": true})).into_response()
}

fn in_place_of_demo(old: &Existing, input: &Input) -> Option<String> {
    let text = super::files::without_demo_printer(&old.text).ok()?;
    let empty = old.rewritten(text).ok()?;
    crate::init::app_build(&input.flags().ok()?, &empty)
        .ok()
        .map(|setup| setup.text)
}

fn boxed_problem(status: StatusCode, message: &str) -> Box<Response> {
    Box::new(problem(status, message))
}

/// Writes the new config and keeps the old one until the next start has worked.
async fn put_in_place(
    form: &Form,
    state: &mut FormState,
    text: String,
    name: String,
    step: Step,
) -> Result<(), Box<Response>> {
    let Ok(replacement) = state.snapshot.rewritten(text) else {
        return Err(boxed_problem(
            StatusCode::BAD_REQUEST,
            "These fields do not produce a valid config. Check them and try again.",
        ));
    };
    let original = state.snapshot.clone();
    let path = form.path.clone();
    let write = replacement.text.clone();
    if !matches!(
        tokio::task::spawn_blocking(move || original.replace(&path, &write)).await,
        Ok(Ok(()))
    ) {
        return Err(boxed_problem(StatusCode::CONFLICT, "The config changed or cannot be replaced privately. Nothing was changed by this save. Check the file and folder permissions, then open the app again."));
    }
    state.rollback = Some(std::mem::replace(&mut state.snapshot, replacement));
    state.added_name = name;
    state.step = step;
    Ok(())
}

static WAITS_FOR_RESTART: &str =
    "An earlier change is waiting for the next start. Use Restart Print first.";
static LAYOUT: &str = "Print cannot change this printer safely, because of how the config file is written. Nothing was changed. Edit the file by hand; its place is under Details.";

/// New preparations and starts are refused from here on, so what is checked now stays true
/// until the restart. Stop and Cancel go on.
async fn hold<'a>(app: &Shared, form: &'a Form, id: &str) -> Result<Removing<'a>, Box<Response>> {
    let hold = Removing(&form.changing, false);
    form.changing.store(true, Ordering::SeqCst);
    // This request is the one that counts.
    if app
        .config
        .app
        .as_ref()
        .is_none_or(|session| session.active.load(Ordering::SeqCst) != 1)
    {
        return Err(boxed_problem(
            StatusCode::CONFLICT,
            "An action is still in progress. Read its result, then try again.",
        ));
    }
    match crate::server::printer_in_use(app, id).await {
        Some(reason) => Err(boxed_problem(StatusCode::CONFLICT, reason)),
        None => Ok(hold),
    }
}

/// Saves the changed fields of one printer. Its id stays, and with it its history.
async fn change(
    app: &Shared,
    form: &Form,
    state: &mut FormState,
    input: &Input,
    built: &str,
) -> Response {
    let Ok(built) = crate::config::Config::from_text(built, None) else {
        return problem(StatusCode::BAD_REQUEST, LAYOUT);
    };
    let printers = &state.snapshot.config.printers;
    let at = printers.iter().position(|printer| printer.id == input.id);
    let (Some(at), Some(new)) = (at, built.printers.first()) else {
        return problem(StatusCode::CONFLICT, GONE);
    };
    let Some(old) = printers.get(at) else {
        return problem(StatusCode::CONFLICT, GONE);
    };
    let text = |value: &Option<String>| value.clone().map(toml::Value::from);
    let fields: Vec<(&str, Option<toml::Value>)> = [
        ("name", Some(old.name.clone()), Some(new.name.clone())),
        ("url", old.url.clone(), new.url.clone()),
        ("host", old.host.clone(), new.host.clone()),
        ("api_key", old.api_key.clone(), new.api_key.clone()),
        ("username", old.username.clone(), new.username.clone()),
        ("password", old.password.clone(), new.password.clone()),
        ("serial", old.serial.clone(), new.serial.clone()),
        (
            "access_code",
            old.access_code.clone(),
            new.access_code.clone(),
        ),
        (
            "cert_sha256",
            old.cert_sha256.clone(),
            new.cert_sha256.clone(),
        ),
        ("profile", old.profile.clone(), new.profile.clone()),
        ("slug", old.slug.clone(), new.slug.clone()),
    ]
    .into_iter()
    .filter(|(_, old, new)| old != new)
    .map(|(key, _, new)| (key, text(&new)))
    .chain((old.nozzle_diameter != new.nozzle_diameter).then(|| {
        (
            "nozzle_diameter",
            new.nozzle_diameter.map(toml::Value::from),
        )
    }))
    .collect();
    if fields.is_empty() {
        return Json(serde_json::json!({"message": "Nothing was changed.", "saved": false}))
            .into_response();
    }
    let Ok(text) = super::files::with_printer(&state.snapshot.text, at, &fields) else {
        return problem(StatusCode::CONFLICT, LAYOUT);
    };
    let mut hold = match hold(app, form, &input.id).await {
        Ok(hold) => hold,
        Err(response) => return *response,
    };
    let name = input.name.clone();
    if let Err(response) = put_in_place(form, state, text, name, Step::Changed).await {
        return *response;
    }
    hold.1 = true;
    state.message =
        "The new settings are saved for the next start. Use Restart Print to bring them into use."
            .into();
    Json(serde_json::json!({"message": state.message, "saved": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Removal {
    id: String,
    revision: String,
}
/// Takes one printer out of the config. Nothing is sent to it, and its history stays.
pub(crate) async fn remove(
    State(app): State<Shared>,
    headers: HeaderMap,
    sent: Sent<Removal>,
) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(form) = form(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let input = match read(sent) {
        Ok(input) => input,
        Err(status) => return unreadable(status),
    };
    let Ok(mut state) = form.state.try_lock() else {
        return problem(
            StatusCode::CONFLICT,
            "Another config change is in progress. Wait for its result.",
        );
    };
    if state.rollback.is_some() {
        return problem(StatusCode::CONFLICT, WAITS_FOR_RESTART);
    }
    if input.revision != revision(&state.snapshot.text) {
        return problem(StatusCode::CONFLICT, CHANGED_ELSEWHERE);
    }
    let config = &state.snapshot.config;
    let printers = &config.printers;
    let at = printers.iter().position(|printer| printer.id == input.id);
    let Some((at, name)) =
        at.and_then(|at| printers.get(at).map(|printer| (at, printer.name.clone())))
    else {
        return problem(StatusCode::CONFLICT, GONE);
    };
    if config.backend.kind == "simulated" {
        return problem(
            StatusCode::CONFLICT,
            "The simulated printer goes when you add your own printer.",
        );
    }
    let text = super::files::without_printer(&state.snapshot.text, at).and_then(|text| {
        if printers.len() == 1 {
            super::files::with_demo_printer(&text)
        } else {
            Ok(text)
        }
    });
    let Some(text) = text
        .ok()
        .filter(|text| state.snapshot.rewritten(text.clone()).is_ok())
    else {
        return problem(StatusCode::CONFLICT, LAYOUT);
    };
    let mut hold = match hold(&app, form, &input.id).await {
        Ok(hold) => hold,
        Err(response) => return *response,
    };
    if let Err(response) = put_in_place(form, &mut state, text, name, Step::Removed).await {
        return *response;
    }
    hold.1 = true;
    state.message =
        "The printer leaves with the next start. Use Restart Print to finish removing it.".into();
    Json(serde_json::json!({"message": state.message, "saved": true})).into_response()
}
pub(crate) async fn restart(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if !protected(&headers) {
        return problem(
            StatusCode::FORBIDDEN,
            "Use the printer form on this app's page.",
        );
    }
    let Some(session) = &app.config.app else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(form) = &session.printer_form else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if session.busy() {
        return problem(StatusCode::CONFLICT, "An action is still in progress. Print will use your printer after the next start. Read the action's result, then choose Restart Print.");
    }
    form.restart.store(true, Ordering::SeqCst);
    let _ = session.quit.send(true);
    Json(serde_json::json!({"message": "Starting again with your printers..."})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt as _;

    fn input(kind: &str) -> Input {
        Input {
            kind: kind.into(),
            name: "Workshop".into(),
            address: if matches!(
                kind,
                "bambu" | "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1"
            ) {
                "127.0.0.1"
            } else {
                "http://127.0.0.1:1"
            }
            .into(),
            api_key: "synthetic-secret".into(),
            serial: "TESTSERIAL".into(),
            access_code: "synthetic-code".into(),
            cert_sha256: "a".repeat(64),
            profile: "resin".into(),
            slug: "bench".into(),
            nozzle_diameter: Some(0.4),
            ..Input::default()
        }
    }
    fn clean_input(kind: &str) -> Input {
        let mut value = input(kind);
        if !matches!(
            kind,
            "prusalink" | "octoprint" | "moonraker" | "snapmaker-u1" | "repetier"
        ) {
            value.api_key.clear();
        }
        if kind != "bambu" {
            value.serial.clear();
            value.access_code.clear();
            value.cert_sha256.clear();
        }
        if kind != "elegoo-sdcp" {
            value.profile.clear();
        }
        if kind != "repetier" {
            value.slug.clear();
        }
        if !matches!(kind, "prusalink" | "duet" | "duet-sbc" | "repetier") {
            value.nozzle_diameter = None;
        }
        if kind == "simulated" {
            value.address.clear();
        }
        value
    }
    #[test]
    fn all_init_kinds_round_trip_without_contacting_a_printer() {
        for kind in [
            "simulated",
            "prusalink",
            "octoprint",
            "moonraker",
            "snapmaker-u1",
            "duet",
            "duet-sbc",
            "repetier",
            "bambu",
            "elegoo-sdcp",
            "snapmaker-2",
            "snapmaker-j1",
        ] {
            let setup = clean_input(kind).build().unwrap();
            let config = crate::config::Config::from_text(&setup.text, None).unwrap();
            assert_eq!(config.printers[0].name, "Workshop");
            assert_eq!(
                config.printers[0].kind.as_deref().unwrap_or("simulated"),
                kind
            );
        }
    }
    #[test]
    fn bad_fields_never_return_submitted_values() {
        let mut value = clean_input("octoprint");
        value.name = "bad\nname".into();
        assert!(value.build().err().unwrap().starts_with("Name:"));
        value.name = "Workshop".into();
        value.address = "http://synthetic-secret@127.0.0.1".into();
        let error = value.build().err().unwrap();
        assert!(error.starts_with("Address:"));
        assert!(!error.contains("synthetic-secret"));
        value.address = "invalid://synthetic-secret".into();
        assert!(!value.build().err().unwrap().contains("synthetic-secret"));
    }
    fn fixture() -> (
        tempfile::TempDir,
        Arc<Form>,
        Arc<super::super::Session>,
        axum::Router,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        super::super::files::new_file(&path, super::super::files::DEMO).unwrap();
        let form = Form::new(path).unwrap();
        let (mut session, _) = super::super::Session::new(None, "a".repeat(32));
        Arc::get_mut(&mut session).unwrap().printer_form = Some(form.clone());
        let config = crate::config::Config::from_text(super::super::files::DEMO, None).unwrap();
        let backend = Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .unwrap(),
        );
        let mut settings = crate::ServerConfig {
            app: Some(session.clone()),
            ..Default::default()
        };
        settings.storage.data_dir = root.path().join("data");
        (root, form, session, crate::router(backend, settings))
    }
    fn request(path: &str, body: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "127.0.0.1:8730")
            .header("x-dutchman-print-app", "quit")
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }
    async fn text(response: Response) -> String {
        String::from_utf8(
            to_bytes(response.into_body(), 100_000)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn save_preserves_comments_rejects_duplicate_and_changed_config() {
        let (_root, form, _session, app) = fixture();
        let token = revision(&form.state.lock().await.snapshot.text);
        let body = serde_json::json!({"kind":"simulated", "name":"Another demo", "revision":token})
            .to_string();
        let response = app
            .clone()
            .oneshot(request("/app/printers/save", &body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let new = crate::config::Config::load(&form.path).unwrap();
        assert_eq!(new.printers.len(), 2);
        assert_eq!(new.printers[0].name, "Try it out (simulated)");
        // Commit the in-memory restart checkpoint without starting any listener.
        form.started().await;
        let token = revision(&form.state.lock().await.snapshot.text);
        let duplicate =
            serde_json::json!({"kind":"simulated", "name":"Another demo", "revision":token})
                .to_string();
        assert_eq!(
            app.clone()
                .oneshot(request("/app/printers/save", &duplicate))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let changed = format!(
            "# Edited elsewhere\n{}",
            std::fs::read_to_string(&form.path).unwrap()
        );
        std::fs::write(&form.path, &changed).unwrap();
        let body = serde_json::json!({"kind":"simulated", "name":"Third demo", "revision":token})
            .to_string();
        assert_eq!(
            app.oneshot(request("/app/printers/save", &body))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), changed);
    }
    #[tokio::test]
    async fn rollback_restores_the_exact_old_text() {
        let (_root, form, _session, app) = fixture();
        let before = std::fs::read(&form.path).unwrap();
        let token = revision(&form.state.lock().await.snapshot.text);
        let body = serde_json::json!({"kind":"simulated", "name":"Another demo", "revision":token})
            .to_string();
        assert_eq!(
            app.oneshot(request("/app/printers/save", &body))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        form.recover("Cannot restore saved jobs with the saved printer settings.")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&form.path).unwrap(), before);
        assert!(form
            .state
            .lock()
            .await
            .message
            .contains("Another demo was not added"));
    }
    #[tokio::test]
    async fn busy_restart_keeps_service_and_config_running() {
        let (_root, form, session, app) = fixture();
        let before = std::fs::read(&form.path).unwrap();
        let active = session.enter();
        let response = app
            .oneshot(request("/app/printers/restart", "{}"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(!*session.quit.borrow());
        assert!(!form.restart.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&form.path).unwrap(), before);
        drop(active);
    }
    #[tokio::test]
    async fn origin_header_body_limits_and_serve_absence() {
        let (_root, _form, _session, app) = fixture();
        let mut other = request("/app/printers/save", "{}");
        other
            .headers_mut()
            .insert("origin", "https://elsewhere.invalid".parse().unwrap());
        assert_eq!(
            app.clone().oneshot(other).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let mut missing = request("/app/printers/check", "{}");
        missing.headers_mut().remove("x-dutchman-print-app");
        assert_eq!(
            app.clone().oneshot(missing).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let response = app
            .clone()
            .oneshot(request("/app/printers/check", &"x".repeat(4097)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let response = app.oneshot(request("/app/printers/check", r#"{"kind":"octoprint","name":"Bench","address":"invalid://synthetic-secret","api_key":"synthetic-secret"}"#)).await.unwrap();
        assert!(!text(response).await.contains("synthetic-secret"));
        let config = crate::config::Config::from_text(super::super::files::DEMO, None).unwrap();
        let backend = Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .unwrap(),
        );
        let mut settings = crate::ServerConfig::default();
        settings.storage.data_dir = _root.path().join("serve-data");
        let serve = crate::router(backend, settings);
        for route in [
            "/app/printers",
            "/app/printers/find",
            "/app/printers/check",
            "/app/printers/certificate",
            "/app/printers/save",
            "/app/printers/restart",
            "/app/update",
            "/app/demo-print",
            "/printer.js",
        ] {
            assert_eq!(
                serve
                    .clone()
                    .oneshot(request(route, "{}"))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NOT_FOUND
            );
        }
    }
    #[tokio::test]
    async fn the_top_of_the_page_leads_to_the_form() {
        let (_root, _form, _session, app) = fixture();
        let page = Request::builder()
            .uri("/farm")
            .header("host", "127.0.0.1:8730")
            .body(Body::empty())
            .unwrap();
        let html = text(app.oneshot(page).await.unwrap()).await;
        let (top, rest) = html.split_once("</header>").unwrap();
        for fact in [
            "class=\"primary\" type=\"button\" aria-controls=\"printer-setup\">Add a printer</button>",
            "#using-it-from-solidcraft\"",
            "#upload-from-a-slicer\"",
        ] {
            assert!(top.contains(fact), "{fact}");
        }
        let form = rest.find("<section id=\"printer-setup\" hidden").unwrap();
        assert!(form < rest.find("id=\"printers\"").unwrap());
        // The fixture has no first-open config, so this is the page for real printers.
        let stop = rest
            .find("To stop a print, use Stop on the printer")
            .unwrap();
        assert!(stop < rest.find("id=\"printer-list\"").unwrap());
        assert!(!html.contains("demo-print"));
        assert!(!html.contains("data-simulated"));
        assert!(!html.contains("check_for_updates"));
        assert!(!html.contains("only-shows"));
    }
    /// The fixture as the first open makes it: one simulated printer the demo may use.
    fn first_open() -> (
        tempfile::TempDir,
        Arc<Form>,
        Arc<super::super::Session>,
        axum::Router,
    ) {
        let (root, form, _, _) = fixture();
        let (mut session, _) = super::super::Session::new(Some(form.path.clone()), "a".repeat(32));
        Arc::get_mut(&mut session).unwrap().printer_form = Some(form.clone());
        let app = router(&root, &session, super::super::files::DEMO);
        (root, form, session, app)
    }
    fn router(
        root: &tempfile::TempDir,
        session: &Arc<super::super::Session>,
        config: &str,
    ) -> axum::Router {
        let config = crate::config::Config::from_text(config, None).unwrap();
        let backend = Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .unwrap(),
        );
        let mut settings = crate::ServerConfig {
            app: Some(session.clone()),
            ..Default::default()
        };
        settings.storage.data_dir = root.path().join("first-open-data");
        super::super::files::private_dir(&settings.storage.data_dir).unwrap();
        crate::router(backend, settings)
    }
    async fn get(app: &axum::Router, path: &str) -> serde_json::Value {
        let request = Request::builder()
            .uri(path)
            .header("host", "127.0.0.1:8730")
            .body(Body::empty())
            .unwrap();
        serde_json::from_str(&text(app.clone().oneshot(request).await.unwrap()).await).unwrap()
    }
    #[tokio::test]
    async fn one_click_runs_a_whole_print_on_the_simulated_printer() {
        let (_root, _form, _session, app) = first_open();
        let page = Request::builder()
            .uri("/farm")
            .header("host", "127.0.0.1:8730")
            .body(Body::empty())
            .unwrap();
        let html = text(app.clone().oneshot(page).await.unwrap()).await;
        assert!(html.contains(">Try a demo print</button>"));
        assert!(html.contains("data-simulated=\"yes\""));

        let mut bare = request("/app/demo-print", "");
        bare.headers_mut().remove("x-dutchman-print-app");
        let refused = app.clone().oneshot(bare).await.unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        let mut other = request("/app/demo-print", "");
        other
            .headers_mut()
            .insert("origin", "https://elsewhere.invalid".parse().unwrap());
        let refused = app.clone().oneshot(other).await.unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(get(&app, "/api/v1/printers").await[0]["state"], "idle");

        let started = app
            .clone()
            .oneshot(request("/app/demo-print", ""))
            .await
            .unwrap();
        assert_eq!(started.status(), StatusCode::OK);
        let job: serde_json::Value = serde_json::from_str(&text(started).await).unwrap();
        assert_eq!(job["name"], "Demo print");
        let printers = get(&app, "/api/v1/printers").await;
        assert_eq!(printers[0]["state"], "printing");
        assert_eq!(printers[0]["job_name"], "Demo print");

        // A second click starts nothing more and leaves no job waiting.
        let again = app
            .clone()
            .oneshot(request("/app/demo-print", ""))
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::CONFLICT);
        assert_eq!(
            get(&app, "/api/v1/jobs").await["jobs"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }
    #[tokio::test]
    async fn the_demo_print_is_refused_for_every_real_printer() {
        // The page of a real farm has no demo, whatever the request says.
        let (_root, _form, _session, app) = fixture();
        let refused = app
            .clone()
            .oneshot(request("/app/demo-print", ""))
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert!(text(refused)
            .await
            .contains("Your printers were left alone"));
        assert_eq!(
            get(&app, "/api/v1/jobs").await["jobs"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // Even a session that still says "simulated" is not believed over the backend.
        let (root, _form, session, _) = first_open();
        let value = clean_input("octoprint");
        let setup = value.build().unwrap();
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        let backend = Arc::new(crate::printers::Printers::new(config).unwrap());
        let mut settings = crate::ServerConfig {
            app: Some(session.clone()),
            ..Default::default()
        };
        settings.storage.data_dir = root.path().join("real-data");
        let app = crate::router(backend, settings);
        let refused = app
            .clone()
            .oneshot(request("/app/demo-print", ""))
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert!(text(refused)
            .await
            .contains("only for the simulated printer"));
        assert_eq!(
            get(&app, "/api/v1/jobs").await["jobs"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // While a real printer takes the demo's place, nothing starts either.
        let (_root, _form, session, app) = first_open();
        session
            .printer_form
            .as_ref()
            .unwrap()
            .removing_demo
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = app.oneshot(request("/app/demo-print", "")).await.unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
    }
    #[tokio::test]
    async fn the_update_box_is_saved_in_the_config_and_followed_at_once() {
        let (_root, form, _session, app) = first_open();
        let change = |body: &'static str| {
            let app = app.clone();
            async move {
                let response = app.oneshot(request("/app/update", body)).await.unwrap();
                (response.status(), text(response).await)
            }
        };
        let (status, body) = change(r#"{"enabled":true}"#).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(get(&app, "/app/update").await["enabled"], true);
        let (status, _) = change(r#"{"enabled":false}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(get(&app, "/app/update").await["enabled"], false);
        let saved = std::fs::read_to_string(&form.path).unwrap();
        assert!(saved.starts_with(super::super::files::DEMO));
        assert!(saved.ends_with("[app]\ncheck_for_updates = false\n"));
        // It is still the first-open config, so a real printer can take its place.
        assert_eq!(
            get(&app, "/app/printers").await["can_remove_simulated"],
            true
        );

        for wrong in [
            "",
            "{}",
            r#"{"enabled":"synthetic-secret"}"#,
            r#"{"enabled":true,"x":1}"#,
        ] {
            let (status, body) = change(wrong).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!body.contains("synthetic-secret"));
        }
        let mut bare = request("/app/update", r#"{"enabled":true}"#);
        bare.headers_mut().remove("x-dutchman-print-app");
        let refused = app.clone().oneshot(bare).await.unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), saved);

        // The choice stays when a real printer takes the demo's place.
        let mut body = serde_json::json!({
            "kind": "octoprint", "name": "Bench", "address": "http://127.0.0.1:9",
            "api_key": "k", "remove_simulated": true,
        });
        body["revision"] = get(&app, "/app/printers").await["revision"].clone();
        let response = app
            .clone()
            .oneshot(request("/app/printers/save", &body.to_string()))
            .await
            .unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::OK, "{}", text(response).await);
        let real = std::fs::read_to_string(&form.path).unwrap();
        assert!(real.contains("octoprint") && !real.contains("simulated"));
        assert!(real.contains("check_for_updates = false"));
        // Until the restart, the file belongs to the saved printer.
        let (status, _) = change(r#"{"enabled":true}"#).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), real);
    }
    #[tokio::test]
    async fn a_refused_login_names_the_key_and_not_the_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let refusing = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async { StatusCode::FORBIDDEN });
            axum::serve(listener, app).await.unwrap();
        });
        let (_root, _form, _session, app) = fixture();
        for kind in ["octoprint", "moonraker", "prusalink", "repetier"] {
            let mut value = clean_input(kind);
            value.address.clone_from(&address);
            let body = serde_json::json!({
                "kind": kind, "name": value.name, "address": value.address,
                "api_key": value.api_key, "slug": value.slug,
                "nozzle_diameter": value.nozzle_diameter,
            });
            let response = app
                .clone()
                .oneshot(request("/app/printers/check", &body.to_string()))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{kind}");
            let body = text(response).await;
            assert!(
                body.contains("the printer refused the login"),
                "{kind}: {body}"
            );
            assert!(body.contains("\"checked\":false"), "{kind}: {body}");
            assert!(!body.contains("synthetic-secret"), "{kind}");
        }
        refusing.abort();
    }
    const TWO: &str = "# My farm\n[backend]\nkind = \"printers\"\nslice = false\n\n# By the window\n[[printers]]\nid = \"one\"\nname = \"Workshop\" # the old one\nkind = \"octoprint\"\nmodel = \"Any\"\nurl = \"http://127.0.0.1:1\"\napi_key = \"synthetic#secret\" # from June\nslicer = \"none\"\n\n# In the cellar\n[[printers]]\nid = \"two\"\nname = \"Cellar\"\nkind = \"prusalink\"\nmodel = \"MINI\"\nurl = \"http://127.0.0.1:1\"\nusername = \"maker\"\npassword = \"synthetic-password\"\nslicer = \"none\"\n\n[app]\ncheck_for_updates = false\n";
    /// The app with real printer kinds at a closed local port. Nothing leaves this computer.
    fn real(text: &str) -> (tempfile::TempDir, Arc<Form>, axum::Router) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        super::super::files::new_file(&path, text).unwrap();
        let data = root.path().join("data");
        super::super::files::private_dir(&data).unwrap();
        let app = real_app(&path, &data);
        (root, app.0, app.1)
    }
    fn real_app(path: &std::path::Path, data: &std::path::Path) -> (Arc<Form>, axum::Router) {
        let form = Form::new(path.to_path_buf()).unwrap();
        let (mut session, _) = super::super::Session::new(None, "a".repeat(32));
        Arc::get_mut(&mut session).unwrap().printer_form = Some(form.clone());
        let config = crate::config::Config::load(path).unwrap();
        let backend = Arc::new(crate::printers::Printers::new(config).unwrap());
        let mut settings = crate::ServerConfig {
            app: Some(session),
            ..Default::default()
        };
        settings.storage.data_dir = data.to_path_buf();
        (form, crate::router(backend, settings))
    }
    async fn post(app: &axum::Router, path: &str, body: serde_json::Value) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(request(path, &body.to_string()))
            .await
            .unwrap();
        (response.status(), text(response).await)
    }
    #[tokio::test]
    async fn a_saved_printer_is_changed_in_place_and_its_key_never_leaves_the_service() {
        let (_root, form, app) = real(TWO);
        let info = get(&app, "/app/printers").await;
        assert_eq!(info["printers"][0]["saved"], serde_json::json!(["api_key"]));
        assert_eq!(
            info["printers"][1]["saved"],
            serde_json::json!(["password"])
        );
        assert_eq!(info["printers"][1]["username"], "maker");
        assert!(!info.to_string().contains("synthetic"), "{info}");
        // The saved key is used, and it is not in any answer.
        let fields = serde_json::json!({"revision": info["revision"], "id": "one",
            "kind": "octoprint", "name": "Attic", "address": "http://127.0.0.1:2", "api_key": ""});
        let (status, said) = post(&app, "/app/printers/check", fields.clone()).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(!said.contains("synthetic"), "{said}");
        let (status, said) = post(&app, "/app/printers/save", fields).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(!said.contains("synthetic"), "{said}");
        assert_eq!(
            std::fs::read_to_string(&form.path).unwrap(),
            TWO.replace("\"Workshop\"", "\"Attic\"").replacen(
                "http://127.0.0.1:1",
                "http://127.0.0.1:2",
                1
            )
        );
        // Until the restart nothing new is prepared, and no second change is taken.
        assert!(form.changing());
        let (status, said) = post(&app, "/api/v1/jobs", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("settings are being changed"), "{said}");
        let (status, said) = post(
            &app,
            "/app/printers/remove",
            serde_json::json!({"id": "two", "revision": info["revision"]}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("Use Restart Print first"), "{said}");
        form.started().await;
        assert!(!form.changing());
        let info = get(&app, "/app/printers").await;
        assert!(info["message"].as_str().unwrap().contains("changed: Attic"));
    }
    #[tokio::test]
    async fn a_failed_start_after_a_change_brings_the_old_config_back() {
        let (_root, form, app) = real(TWO);
        let info = get(&app, "/app/printers").await;
        let (status, said) = post(
            &app,
            "/app/printers/remove",
            serde_json::json!({"id": "one", "revision": info["revision"]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_ne!(std::fs::read_to_string(&form.path).unwrap(), TWO);
        form.recover("Cannot restore saved jobs with the saved printer settings.")
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), TWO);
        assert!(!form.changing());
        let info = get(&app, "/app/printers").await;
        let message = info["message"].as_str().unwrap();
        assert!(message.contains("Workshop was not removed"), "{message}");
    }
    #[tokio::test]
    async fn prusalink_takes_a_new_key_or_a_new_password_but_not_half_of_each() {
        let config = crate::config::Config::from_text(TWO, None).unwrap();
        let change = |api_key: &str, username: &str, password: &str| {
            Input {
                id: "two".into(),
                kind: "prusalink".into(),
                name: "Cellar".into(),
                address: "http://127.0.0.1:1".into(),
                api_key: api_key.into(),
                username: username.into(),
                password: password.into(),
                ..Input::default()
            }
            .with_saved(&config)
            .map(|input| (input.api_key, input.username, input.password))
        };
        let owned = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            change("", "maker", "").unwrap(),
            owned("", "maker", "synthetic-password")
        );
        assert_eq!(change("new", "maker", "").unwrap(), owned("new", "", ""));
        assert_eq!(
            change("", "maker", "other").unwrap(),
            owned("", "maker", "other")
        );
        let keyed = TWO.replace(
            "username = \"maker\"\npassword = \"synthetic-password\"",
            "api_key = \"k\"",
        );
        let config = crate::config::Config::from_text(&keyed, None).unwrap();
        let change = |username: &str, password: &str| {
            Input {
                id: "two".into(),
                kind: "prusalink".into(),
                username: username.into(),
                password: password.into(),
                ..Input::default()
            }
            .with_saved(&config)
            .map(|input| (input.api_key, input.username, input.password))
        };
        assert_eq!(change("", "").unwrap(), owned("k", "", ""));
        assert_eq!(change("maker", "p").unwrap(), owned("", "maker", "p"));
        assert!(change("maker", "").unwrap_err().starts_with("Password: "));
    }
    #[tokio::test]
    async fn changing_and_removing_are_refused_for_old_pages_edits_and_strangers() {
        let (_root, form, app) = real(TWO);
        let old = get(&app, "/app/printers").await["revision"].clone();
        for (id, token, expected) in [
            ("one", serde_json::json!("other"), "changed in the meantime"),
            ("gone", old.clone(), "no longer in the config"),
        ] {
            let body = serde_json::json!({"id": id, "revision": token});
            let (status, said) = post(&app, "/app/printers/remove", body).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(said.contains(expected), "{said}");
        }
        let body = serde_json::json!({"id": "two", "revision": old, "kind": "octoprint",
            "name": "Cellar", "address": "http://127.0.0.1:1", "api_key": "synthetic-secret"});
        let (status, said) = post(&app, "/app/printers/save", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            said.contains("Kind: The kind of a saved printer stays"),
            "{said}"
        );
        // Edited by hand after the page was read: the file wins.
        let edited = format!("{TWO}# mine\n");
        std::fs::write(&form.path, &edited).unwrap();
        let body = serde_json::json!({"id": "one", "revision": old});
        let (status, _) = post(&app, "/app/printers/remove", body).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), edited);
        assert!(!form.changing());
        // Without the app's header nothing happens.
        let mut plain = request("/app/printers/remove", "{}");
        plain.headers_mut().remove("x-dutchman-print-app");
        let response = app.clone().oneshot(plain).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        // A damaged config is never rewritten.
        std::fs::write(&form.path, "broken [").unwrap();
        let body = serde_json::json!({"id": "one", "revision": old});
        let (status, _) = post(&app, "/app/printers/remove", body).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(&form.path).unwrap(), "broken [");
    }
    /// A saved job as the real backend writes it.
    fn job(printer: &str, state: &str, attempted: bool) -> serde_json::Value {
        serde_json::json!({
            "job": {"id": "a".repeat(32), "printer": printer, "name": "Bracket", "state": state,
                "estimate": {}, "progress": null, "seconds_left": null},
            "path": "bracket.gcode", "digest": "d", "info": null, "remote": null,
            "attempted": attempted, "filename": "bracket.gcode", "profiles": null
        })
    }
    fn save_job(data: &std::path::Path, job: &serde_json::Value) {
        let id = "a".repeat(32);
        super::super::files::private_dir(data).unwrap();
        for (name, text) in [
            ("jobs.json", serde_json::json!({&id: job})),
            (
                "saved.json",
                serde_json::json!({&id: {"created": {"secs": 4_000_000_000_u64, "nanos": 0}, "preview": null}}),
            ),
        ] {
            std::fs::write(data.join(name), text.to_string()).unwrap();
        }
    }
    #[tokio::test]
    async fn a_printer_in_use_is_neither_changed_nor_removed() {
        for (printer, state, attempted, refused) in [
            ("one", "ready", false, true),
            ("one", "ready", true, true),
            ("one", "printing", true, true),
            ("one", "paused", true, true),
            ("one", "done", false, false),
            ("two", "printing", true, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("config.toml");
            super::super::files::new_file(&path, TWO).unwrap();
            let data = root.path().join("data");
            save_job(&data, &job(printer, state, attempted));
            let (form, app) = real_app(&path, &data);
            let token = get(&app, "/app/printers").await["revision"].clone();
            let case = format!("{printer} {state} {attempted}");
            if refused {
                let body = serde_json::json!({"id": "one", "revision": token, "kind": "octoprint",
                    "name": "Attic", "address": "http://127.0.0.1:1"});
                let (status, said) = post(&app, "/app/printers/save", body).await;
                assert_eq!(status, StatusCode::CONFLICT, "{case}: {said}");
                assert!(said.contains("Finish or cancel that job"), "{case}: {said}");
            }
            let body = serde_json::json!({"id": "one", "revision": token});
            let (status, said) = post(&app, "/app/printers/remove", body).await;
            let expected = if refused {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            };
            assert_eq!(status, expected, "{case}: {said}");
            assert_eq!(form.changing(), !refused, "{case}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap() == TWO,
                refused,
                "{case}"
            );
        }
    }
    #[tokio::test]
    async fn an_action_going_out_keeps_the_printers_as_they_are() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        super::super::files::new_file(&path, TWO).unwrap();
        let form = Form::new(path.clone()).unwrap();
        let (mut session, _) = super::super::Session::new(None, "a".repeat(32));
        Arc::get_mut(&mut session).unwrap().printer_form = Some(form.clone());
        let config = crate::config::Config::load(&path).unwrap();
        let mut settings = crate::ServerConfig {
            app: Some(session.clone()),
            ..Default::default()
        };
        settings.storage.data_dir = root.path().join("data");
        super::super::files::private_dir(&settings.storage.data_dir).unwrap();
        let app = crate::router(
            Arc::new(crate::printers::Printers::new(config).unwrap()),
            settings,
        );
        let token = get(&app, "/app/printers").await["revision"].clone();
        let active = session.enter();
        let body = serde_json::json!({"id": "one", "revision": token});
        let (status, said) = post(&app, "/app/printers/remove", body.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(said.contains("still in progress"), "{said}");
        assert!(!form.changing());
        drop(active);
        let (status, said) = post(&app, "/app/printers/remove", body).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(!std::fs::read_to_string(&path).unwrap().contains("Workshop"));
    }
    #[tokio::test]
    async fn removing_the_last_printer_brings_the_simulated_one_back_and_a_new_one_can_follow() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let data = root.path().join("data");
        let (first, rest) = TWO.split_once("# In the cellar").unwrap();
        let one = format!("{first}[app]{}", rest.split_once("[app]").unwrap().1);
        super::super::files::new_file(&path, &one).unwrap();
        save_job(&data, &job("one", "done", false));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let options = super::super::Options {
            config: Some(path.clone()),
            data: Some(data.clone()),
            first_port: address.port(),
            show: false,
        };
        let folder = data.clone();
        let running = tokio::spawn(async move { super::super::run(&options, folder).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let wait = |expected: &'static str| async move {
            loop {
                assert!(tokio::time::Instant::now() < deadline, "{expected}");
                let request = format!(
                    "GET /app/printers HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
                );
                if let Some((200, body)) =
                    super::super::ask(address, &request, Duration::from_millis(500)).await
                {
                    if body.contains(expected) {
                        return serde_json::from_str::<serde_json::Value>(&body).unwrap();
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let info = wait("revision").await;
        let body = serde_json::json!({"id": "one", "revision": info["revision"]}).to_string();
        let (status, said) = local(address, "/app/printers/remove", Some(body)).await;
        assert_eq!(status, 200, "{said}");
        assert_eq!(
            local(address, "/app/printers/restart", Some("{}".into()))
                .await
                .0,
            200
        );
        let info = wait("removed: Workshop").await;
        assert_eq!(info["simulated"], true);
        assert_eq!(info["can_remove_simulated"], true);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# My farm\n") && text.contains("check_for_updates = false"));
        assert!(!text.contains("synthetic"));
        let kept = std::fs::read_dir(&data).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("printer-jobs-")
        });
        assert!(kept);
        // The same person adds a printer again, and the other settings are still there.
        let body =
            serde_json::json!({"revision": info["revision"], "kind": "octoprint", "name": "Attic",
            "address": "http://127.0.0.1:1", "api_key": "k", "remove_simulated": true})
            .to_string();
        let (status, said) = local(address, "/app/printers/save", Some(body)).await;
        assert_eq!(status, 200, "{said}");
        assert_eq!(
            local(address, "/app/printers/restart", Some("{}".into()))
                .await
                .0,
            200
        );
        let info = wait("added: Attic").await;
        assert_eq!(info["printers"][0]["name"], "Attic");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# My farm\n") && text.contains("check_for_updates = false"));
        assert!(!text.contains("simulated"), "{text}");
        assert_eq!(local(address, "/app/quit", Some("{}".into())).await.0, 200);
        tokio::time::timeout(Duration::from_secs(20), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    #[test]
    fn a_silent_address_a_refusal_and_an_offline_printer_read_differently() {
        let mut said = std::collections::HashSet::new();
        for detail in [
            Some("Printer connection was refused. Check its port and enable the printer API."),
            Some("Printer host was not found. Check the configured hostname and name resolution."),
            Some("Printer reply timed out. Check connectivity and the printer API."),
            Some("Printer returned invalid JSON. Check the API URL; an HTML login page is not a printer API."),
            Some("Fresh OctoPrint telemetry unavailable."),
            Some("Offline after error"),
        ] {
            let words = offline_words("http://192.0.2.5", detail);
            assert!(words.starts_with("Address: ") && words.contains("http://192.0.2.5"));
            assert!(said.insert(words), "{detail:?}");
        }
        assert_eq!(offline_words("a", None), no_status("a"));
    }
    #[test]
    fn every_nozzle_outside_the_range_is_named_as_the_nozzle() {
        for kind in ["prusalink", "duet", "repetier"] {
            for size in [-4.0, 0.0, 40.0, f64::NAN] {
                let mut value = clean_input(kind);
                value.nozzle_diameter = Some(size);
                let error = value.build().err().unwrap();
                assert!(
                    error.starts_with("Nozzle diameter: "),
                    "{kind} {size}: {error}"
                );
            }
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn read_only_folder_leaves_original_unchanged() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_root, form, _session, app) = fixture();
        let before = std::fs::read(&form.path).unwrap();
        let token = revision(&form.state.lock().await.snapshot.text);
        let folder = form.path.parent().unwrap();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let body = serde_json::json!({"kind":"simulated", "name":"Another demo", "revision":token})
            .to_string();
        let status = app
            .oneshot(request("/app/printers/save", &body))
            .await
            .unwrap()
            .status();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(std::fs::read(&form.path).unwrap(), before);
    }
    async fn local(
        address: std::net::SocketAddr,
        path: &str,
        body: Option<String>,
    ) -> (u16, String) {
        let request = match body {
            Some(body) => format!("POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Dutchman-Print-App: quit\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()),
            None => format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
        };
        super::super::ask(address, &request, Duration::from_secs(5))
            .await
            .unwrap()
    }
    #[tokio::test]
    async fn restart_preserves_a_running_simulated_print_without_machine_actions() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let data = root.path().join("data");
        let original = format!(
            "# Keep this comment\n{}external_job = 'Still printing'\n",
            super::super::files::DEMO
        );
        super::super::files::new_file(&path, &original).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let options = super::super::Options {
            config: Some(path.clone()),
            data: Some(data.clone()),
            first_port: address.port(),
            show: false,
        };
        let running = tokio::spawn(async move { super::super::run(&options, data).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while super::super::look(address).await.is_none() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let before = local(address, "/api/v1/printers", None).await;
        assert!(before.1.contains("Still printing"));
        let (_, metadata) = local(address, "/app/printers", None).await;
        let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(metadata["can_remove_simulated"], false);
        let body = serde_json::json!({"kind":"simulated", "name":"Second demo", "revision":metadata["revision"]}).to_string();
        assert_eq!(
            local(address, "/app/printers/save", Some(body)).await.0,
            200
        );
        assert_eq!(
            local(address, "/app/printers/restart", Some("{}".into()))
                .await
                .0,
            200
        );
        loop {
            assert!(tokio::time::Instant::now() < deadline);
            let request = format!(
                "GET /app/printers HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
            );
            if let Some((200, body)) =
                super::super::ask(address, &request, Duration::from_millis(200)).await
            {
                if body.contains("Your printer was added: Second demo") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let after = local(address, "/api/v1/printers", None).await;
        assert!(after.1.contains("Still printing"));
        assert!(after.1.contains("Second demo"));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("# Keep this comment"));
        assert_eq!(local(address, "/app/quit", Some("{}".into())).await.0, 200);
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    #[tokio::test]
    async fn a_finished_demo_print_does_not_keep_a_real_printer_out() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let data = root.path().join("data");
        super::super::files::private_dir(&data).unwrap();
        super::super::files::new_file(&path, &clean_input("octoprint").build().unwrap().text)
            .unwrap();
        let old_jobs = serde_json::json!({"old-job": {
            "job": {"id":"old-job", "printer":"try-it-out", "name":"Finished example", "state":"done", "estimate":{}},
            "created":{"secs":0,"nanos":0}, "elapsed":{"secs":0,"nanos":0}, "since":null
        }}).to_string();
        std::fs::write(data.join("jobs.json"), &old_jobs).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        // No form is passed: the same must work after a quit instead of a restart.
        let opened = super::super::start_with(Some(path), data.clone(), port, None)
            .await
            .unwrap();
        let (status, jobs) = local(opened.address, "/api/v1/jobs", None).await;
        assert_eq!(status, 200, "{jobs}");
        assert!(!jobs.contains("Finished example"));
        let kept = std::fs::read_dir(&data)
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("simulated-jobs-")
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(kept.path().join("jobs.json")).unwrap(),
            old_jobs
        );
        assert_eq!(
            local(opened.address, "/app/quit", Some("{}".into()))
                .await
                .0,
            200
        );
        tokio::time::timeout(Duration::from_secs(10), opened.server.unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    #[tokio::test]
    async fn a_new_setup_that_cannot_restore_jobs_rolls_back_before_publishing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let data = root.path().join("data");
        super::super::files::private_dir(&data).unwrap();
        super::super::files::new_file(&path, super::super::files::DEMO).unwrap();
        let old_jobs = serde_json::json!({"old-job": {
            "job": {"id":"old-job", "printer":"try-it-out", "name":"Finished example", "state":"done", "estimate":{}},
            "created":{"secs":0,"nanos":0}, "elapsed":{"secs":0,"nanos":0}, "since":null,
            // Not purely a simulated job, so it is not set aside and the real backend refuses it.
            "digest":"unclear"
        }}).to_string();
        std::fs::write(data.join("jobs.json"), &old_jobs).unwrap();
        let form = Form::new(path.clone()).unwrap();
        {
            let mut state = form.state.lock().await;
            let text = clean_input("snapmaker-j1").build().unwrap().text;
            let replacement = state.snapshot.rewritten(text).unwrap();
            state.snapshot.replace(&path, &replacement.text).unwrap();
            state.rollback = Some(std::mem::replace(&mut state.snapshot, replacement));
            state.added_name = "Workshop".into();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        // The real backend rejects the synthetic simulation state before reading any host.
        assert!(super::super::start_with(
            Some(path.clone()),
            data.clone(),
            port,
            Some(form.clone())
        )
        .await
        .is_err());
        form.recover("Cannot restore saved jobs with the saved printer settings.")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            super::super::files::DEMO
        );
        assert_eq!(
            std::fs::read_to_string(data.join("jobs.json")).unwrap(),
            old_jobs
        );
        let opened = super::super::start_with(Some(path), data.clone(), port, Some(form.clone()))
            .await
            .unwrap();
        assert!(form
            .state
            .lock()
            .await
            .message
            .contains("Workshop was not added"));
        assert_eq!(
            local(opened.address, "/app/quit", Some("{}".into()))
                .await
                .0,
            200
        );
        tokio::time::timeout(Duration::from_secs(10), opened.server.unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
