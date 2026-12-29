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
    state: Mutex<FormState>,
    work: tokio::sync::Semaphore,
}
struct FormState {
    snapshot: Existing,
    rollback: Option<Existing>,
    message: String,
    added_name: String,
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
            work: tokio::sync::Semaphore::new(1),
            state: Mutex::new(FormState {
                snapshot,
                rollback: None,
                message: String::new(),
                added_name: String::new(),
            }),
        }))
    }
    pub(crate) fn removing_demo(&self) -> bool {
        self.removing_demo.load(Ordering::SeqCst)
    }
    pub(crate) async fn recover(&self, cause: &str) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if let Some(old) = state.rollback.take() {
            state.snapshot.replace(&self.path, &old.text).map_err(|_| "The new service could not start and the config could not be restored safely. Check the config file, then open Print again.")?;
            state.snapshot = Existing::read(&self.path)
                .map_err(|_| "Cannot read the restored config. Check its permissions.")?;
            self.removing_demo.store(false, Ordering::SeqCst);
            let reason = if cause.contains("restore saved jobs") {
                "the saved jobs could not be loaded with its settings"
            } else if cause.contains("ports") {
                "the local listening port was unavailable"
            } else if cause.contains("config") || cause.contains("configuration") {
                "the saved config could not be loaded"
            } else {
                "the local service could not start"
            };
            state.message = format!("{} was not added because {reason}. Your previous config was restored. Check the printer fields, saved jobs, and local service settings, then try again.", state.added_name);
        }
        Ok(())
    }
    pub(crate) async fn started(&self) {
        self.removing_demo.store(false, Ordering::SeqCst);
        let mut state = self.state.lock().await;
        if state.rollback.take().is_some() {
            state.message =
                "Your printer was added. Print is running with the saved config.".into();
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
    Json(serde_json::json!({"path": form.path, "revision": revision(&state.snapshot.text),
        "simulated": demo, "can_remove_simulated": demo && super::files::is_demo(&state.snapshot.text) && crate::server::demo_removable(&app).await,
        "message": state.message, "pending_restart": state.rollback.is_some()})).into_response()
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
impl Input {
    fn flags(&self) -> Result<Flags, &'static str> {
        if self.name.trim().is_empty()
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
        {
            return Err("Name: use a plain name of 1 to 256 bytes.");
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
                "Address: enter the printer's address without a login, query, or fragment.",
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
            return Err("Key: enter the API key, or for PrusaLink enter both user and password.");
        }
        if self.kind == "bambu" {
            if self.serial.is_empty() {
                return Err("Serial: enter the number from the printer's label or device information screen.");
            }
            if self.access_code.is_empty() {
                return Err("Access code: enter the code from the printer's LAN settings.");
            }
            if self.cert_sha256.len() != 64
                || !self.cert_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Certificate: enter the independently checked SHA-256 fingerprint, 64 hexadecimal digits.");
            }
        }
        if matches!(self.kind.as_str(), "duet" | "duet-sbc" | "repetier")
            && self
                .nozzle_diameter
                .is_none_or(|v| !v.is_finite() || v <= 0.0 || v > 10.0)
        {
            return Err("Nozzle diameter: enter the installed size in millimeters, greater than 0 and at most 10.");
        }
        if self.kind == "repetier" && self.slug.is_empty() {
            return Err("Printer slug: enter the slug from the server's printer settings.");
        }
        if self.kind == "elegoo-sdcp" && !matches!(self.profile.as_str(), "centauri" | "resin") {
            return Err("Profile: choose Centauri Carbon or resin.");
        }
        crate::init::build(&flags, None).map_err(|_| "Address or printer fields: these settings are not valid for this kind. Check each field and try again.")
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
    if input.kind != "bambu" {
        return problem(
            StatusCode::BAD_REQUEST,
            "Kind: certificate enrollment is for Bambu LAN printers.",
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
        return problem(StatusCode::BAD_REQUEST, "Address, serial, or access code: check the Bambu LAN fields before reading its certificate.");
    };
    match crate::bambu::fingerprint(&printer).await {
        Ok(report) => Json(serde_json::json!({"cert_sha256": report.cert_sha256, "message": "Compare this SHA-256 fingerprint with the printer through an independent trusted source before accepting it. Reading it alone does not establish trust."})).into_response(),
        Err(_) => problem(StatusCode::BAD_GATEWAY, "Address or serial: Print could not read the Bambu certificate. Check the printer's LAN settings and these fields."),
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
    let message = match result {
        Ok(Ok(printer)) if printer.state == crate::backend::PrinterState::Offline => "Address: the printer reports offline. Check its address and network connection before relying on its status. You can save without a successful check.".into(),
        Ok(Ok(printer)) => format!("Status read once: {}. This does not check whether the bed is clear or authorize a print.", printer.state),
        Ok(Err(crate::backend::Error::Authentication)) => "Key, user, password, or access code: the printer refused the login. Check these fields on the printer.".into(),
        _ => "Address: Print could not read status. Check the address and network connection; for Bambu also check the serial and certificate. You can save without a successful check.".into(),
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
        return problem(StatusCode::CONFLICT, "A printer is already saved for the next start. Use Restart Print before adding another.");
    }
    if input.revision != revision(&state.snapshot.text) {
        return problem(
            StatusCode::CONFLICT,
            "The config changed. Open the app again before adding a printer.",
        );
    }
    let setup = match input.build() {
        Ok(setup) => setup,
        Err(message) => return problem(StatusCode::BAD_REQUEST, message),
    };
    if state
        .snapshot
        .config
        .printers
        .iter()
        .any(|p| p.name.trim().to_lowercase() == input.name.trim().to_lowercase())
    {
        return problem(
            StatusCode::CONFLICT,
            "Name: another printer already has that name. Choose another name.",
        );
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
        if !super::files::is_demo(&state.snapshot.text) {
            return problem(StatusCode::CONFLICT, "This simulated config has been customized. It cannot be replaced safely from this form. Keep it and use a separate config for your real printer.");
        }
        // The choice about update checks is the person's, not the demo's.
        if state.snapshot.text == super::files::DEMO {
            setup.text
        } else {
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
    let replacement = match state.snapshot.rewritten(text) {
        Ok(snapshot) => snapshot,
        Err(_) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "These fields do not produce a valid config. Check them and try again.",
            )
        }
    };
    let original = state.snapshot.clone();
    let path = form.path.clone();
    let write = replacement.text.clone();
    if !matches!(
        tokio::task::spawn_blocking(move || original.replace(&path, &write)).await,
        Ok(Ok(()))
    ) {
        return problem(StatusCode::CONFLICT, "The config changed or cannot be replaced privately. Nothing was changed by this save. Check the file and folder permissions, then open the app again.");
    }
    let snapshot = replacement;
    let old = std::mem::replace(&mut state.snapshot, snapshot);
    state.rollback = Some(old);
    state.added_name = input.name;
    removing.1 = true;
    state.message = "Your printer is saved for the next start. Use Restart Print to bring it into use. Saving does not require a successful connection check.".into();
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
    Json(serde_json::json!({"message": "Starting again with your printer..."})).into_response()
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
                if body.contains("Your printer was added") {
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
