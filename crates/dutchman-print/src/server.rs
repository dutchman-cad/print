//! Private job storage and the plugin HTTP API.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use dutchman_serve::{hardening, upload};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{Mutex, Semaphore};

use crate::backend::{Backend, Error, Job, Options};
use crate::confirmation::{Confirmations, Intent};
use crate::simulated::{Clock, WallClock};
use crate::slicer_upload::{self, Gate};
use crate::upload::ModelKind;

/// Upload, storage, expiry, and preparation limits.
#[derive(Clone, Debug)]
pub struct StorageConfig {
    pub data_dir: PathBuf,
    pub max_upload: u64,
    pub uploads: usize,
    pub max_data: u64,
    pub min_free: u64,
    pub zip: upload::ZipLimits,
    pub keep: Duration,
    pub runs: usize,
}
impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: std::env::temp_dir().join("dutchman-print"),
            max_upload: 200 << 20,
            uploads: 4,
            max_data: 10 << 30,
            min_free: 1 << 30,
            zip: upload::ZipLimits {
                entries: 5_000,
                bytes: 2 << 30,
            },
            keep: Duration::from_secs(60 * 60),
            runs: 2,
        }
    }
}

pub struct ServerConfig {
    pub login: Option<(String, String)>,
    pub public_origin: Vec<String>,
    /// Whether the service listens beyond this computer.
    pub on_network: bool,
    /// Upload, disk, expiry, and concurrency limits, with Dutchman Web's defaults.
    pub storage: StorageConfig,
    pub clock: Arc<dyn Clock>,
    pub clearance_interval: Duration,
    pub clearance_expiry: Duration,
    pub confirmation_ttl: Duration,
    /// Runs a program when a print ends; nothing runs without it.
    pub notify: Option<crate::notify::Settings>,
    /// Keys for uploads from slicers; none turns those routes off.
    pub slicer_upload: crate::slicer_upload::Keys,
    /// Serve the read-only farm page at `/` and `/farm`.
    pub farm_page: bool,
    /// Local desktop session; absent for `serve`.
    pub app: Option<Arc<crate::app::Session>>,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            login: None,
            public_origin: Vec::new(),
            on_network: false,
            storage: StorageConfig::default(),
            clock: Arc::new(WallClock),
            clearance_interval: Duration::from_secs(5),
            clearance_expiry: Duration::from_secs(900),
            confirmation_ttl: Duration::from_secs(60),
            notify: None,
            slicer_upload: Default::default(),
            farm_page: true,
            app: None,
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    #[serde(default)]
    options: Options,
    created: Duration,
    preview: Option<PathBuf>,
    /// The job whose folder holds this copy's files. A job without it has its own folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<String>,
}
impl Saved {
    fn folder<'a>(&'a self, id: &'a str) -> &'a str {
        self.files.as_deref().unwrap_or(id)
    }
}
pub(crate) struct App {
    backend: Arc<crate::safety::Safety>,
    // Stop uses this while the saved files cannot be read: it never reads or writes them.
    stateless: Arc<crate::safety::Safety>,
    /// Jobs whose direct start is under way. The queue does not take them.
    starting: std::sync::Mutex<Vec<String>>,
    pub(crate) raw: Arc<dyn Backend>,
    initialized: Mutex<bool>,
    actions: Mutex<()>,
    expiring: Mutex<()>,
    expiry_dirty: std::sync::atomic::AtomicBool,
    save_health: Arc<crate::save_health::SaveHealth>,
    pub(crate) config: ServerConfig,
    confirmations: Confirmations,
    saved: Mutex<HashMap<String, Saved>>,
    queue: Mutex<Vec<queue::Entry>>,
    uploads: Semaphore,
    runs: Semaphore,
}
pub(crate) type Shared = Arc<App>;
type Problem = (StatusCode, ProblemMessage);

#[derive(Clone, Debug, PartialEq)]
struct ProblemMessage {
    message: String,
    not_sent: bool,
}
impl From<String> for ProblemMessage {
    fn from(message: String) -> Self {
        Self {
            message,
            not_sent: false,
        }
    }
}
impl From<&str> for ProblemMessage {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl std::fmt::Display for ProblemMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
#[derive(Clone)]
struct NotSent;
impl IntoResponse for ProblemMessage {
    fn into_response(self) -> Response {
        let mut response = self.message.into_response();
        if self.not_sent {
            response.extensions_mut().insert(NotSent);
        }
        response
    }
}
fn bad(message: impl Into<String>) -> Problem {
    (StatusCode::BAD_REQUEST, message.into().into())
}
fn slow_read() -> Problem {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        crate::safety::SLOW_READ.into(),
    )
}
fn saved_state_error() -> Problem {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Cannot read saved.json. Check the private data folder and restore a valid backup.".into(),
    )
}
fn internal(_: impl std::fmt::Display) -> Problem {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Cannot keep the job files. Check the private data folder.".into(),
    )
}
fn sent_action_save_error(action: &str) -> Problem {
    let name = match action {
        "start" => "Start",
        "pause" => "Pause",
        "resume" => "Resume",
        "cancel" => "Cancel",
        _ => "Stop",
    };
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("{name} was sent. Cannot keep the job files. Check the private data folder and the printer's status.").into(),
    )
}
fn backend_error(error: Error) -> Problem {
    let status = match &error {
        Error::NotFound => StatusCode::NOT_FOUND,
        Error::Busy | Error::Refused(_) | Error::NotSent(_) => StatusCode::CONFLICT,
        Error::Unavailable | Error::NotSaved | Error::Authentication => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        Error::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        ProblemMessage {
            message: error.to_string(),
            not_sent: matches!(error, Error::NotSent(_)),
        },
    )
}

#[test]
fn unsent_refusal_keeps_conflict_status_and_message() {
    for message in [
        "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.",
        "No command left the backend. Read fresh status and confirm again.",
    ] {
        let (status, body) = backend_error(Error::NotSent(message.into()));
        let (refused_status, refused) = backend_error(Error::Refused(message.into()));
        assert_eq!(status, refused_status);
        assert_eq!(body.message, refused.message);
        assert!(body.not_sent);
        assert!(!refused.not_sent);
    }
}

/// The caller prepares the private data folder before serving.
pub fn router(backend: Arc<dyn Backend>, config: ServerConfig) -> Router {
    router_with_shutdown(backend, config).0
}

/// Returns the safety owner so service shutdown can drain its audit writer.
pub fn router_with_shutdown(
    backend: Arc<dyn Backend>,
    config: ServerConfig,
) -> (Router, Arc<crate::safety::Safety>) {
    let limit = usize::try_from(config.storage.max_upload)
        .unwrap_or(usize::MAX)
        .saturating_add(1 << 20);
    let safety = Arc::new(
        crate::safety::Safety::new(backend.clone())
            .with_store(config.storage.data_dir.join("safety.json"))
            .with_history(config.storage.data_dir.clone())
            .timing(
                config.clock.clone(),
                config
                    .clearance_interval
                    .clamp(Duration::from_secs(2), Duration::from_secs(30)),
                config
                    .clearance_expiry
                    .clamp(Duration::from_secs(60), Duration::from_secs(7200)),
            ),
    );
    safety.monitor();
    let announces = config.notify.is_some();
    if let Some(settings) = config.notify.clone() {
        let interval = config
            .clearance_interval
            .clamp(Duration::from_secs(2), Duration::from_secs(30));
        crate::notify::start(
            settings,
            config.storage.data_dir.clone(),
            &backend,
            interval,
        );
    }
    let confirmations =
        Confirmations::new(Some(config.storage.data_dir.join("confirmations.json")));
    let app = Arc::new(App {
        backend: safety.clone(),
        stateless: Arc::new(crate::safety::Safety::new(backend.clone())),
        starting: Default::default(),
        raw: backend,
        initialized: Mutex::new(false),
        actions: Mutex::new(()),
        expiring: Mutex::new(()),
        expiry_dirty: std::sync::atomic::AtomicBool::new(false),
        uploads: Semaphore::new(config.storage.uploads.clamp(1, Semaphore::MAX_PERMITS)),
        runs: Semaphore::new(config.storage.runs.clamp(1, Semaphore::MAX_PERMITS)),
        save_health: crate::save_health::SaveHealth::register(&config.storage.data_dir),
        config,
        confirmations,
        saved: Mutex::new(HashMap::new()),
        queue: Mutex::new(Vec::new()),
    });
    spawn_expiry(&app);
    if announces {
        spawn_initialize(&app);
    }
    let router = Router::new()
        .route("/healthz", get(health))
        .route("/", get(farm_page))
        .route("/farm", get(farm_page))
        .route("/words.js", get(crate::farm_page::words))
        .route("/farm.js", get(crate::farm_page::script))
        .route("/farm.css", get(crate::farm_page::style))
        .route("/icon.png", get(crate::farm_page::icon))
        .route("/notices", get(crate::farm_page::notices))
        .route(
            "/api/v1/queue",
            get(queue::list_request)
                .post(queue::add)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/v1/queue/proposals", get(queue::proposals_request))
        .route(
            "/api/v1/queue/{id}",
            axum::routing::delete(queue::remove_request),
        )
        .route(
            "/api/v1/queue/{id}/move",
            post(queue::move_entry).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/v1/queue/{id}/confirmations",
            post(queue::challenge).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/v1/queue/{id}/dispatch", post(queue::dispatch))
        .route("/api/v1/printers", get(printers))
        .route("/api/v1/printers/{id}/check", get(checklist))
        .route("/api/v1/history", get(history))
        .route("/api/v1/history/summary", get(history_summary))
        .route(
            "/api/v1/confirmations",
            post(challenge).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/v1/jobs", get(waiting::list).post(create))
        .route("/api/v1/jobs/{id}", get(job))
        .route("/api/v1/jobs/{id}/preview.png", get(preview))
        .route("/api/v1/jobs/{id}/start", post(start))
        .route("/api/v1/jobs/{id}/cancel", post(cancel))
        .route("/api/v1/printers/{id}/stop", post(stop))
        .route("/api/v1/printers/{id}/pause", post(pause))
        .route("/api/v1/printers/{id}/resume", post(resume))
        .route("/api/v1/printers/{id}/clear", post(clear))
        .route("/slicer/api/version", get(slicer_routes::version))
        .route("/slicer/api/files/local", post(slicer_routes::upload));
    let router = if app.config.app.is_some() {
        router
            .route("/app.js", get(crate::farm_page::app_script))
            .route("/update.js", get(crate::farm_page::update_script))
            .route(
                "/app/update",
                get(update_status)
                    .post(crate::app::printer_form::update_checks)
                    .layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/demo-print",
                post(demo_print::demo_print).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/quit",
                post(quit_app).layer(DefaultBodyLimit::max(4096)),
            )
            .route("/printer.js", get(crate::farm_page::printer_script))
            .route("/app/printers", get(crate::app::printer_form::info))
            .route(
                "/app/printers/find",
                post(crate::app::printer_form::find).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/printers/check",
                post(crate::app::printer_form::check).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/printers/certificate",
                post(crate::app::printer_form::certificate).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/printers/save",
                post(crate::app::printer_form::save).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/printers/remove",
                post(crate::app::printer_form::remove).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/app/printers/restart",
                post(crate::app::printer_form::restart).layer(DefaultBodyLimit::max(4096)),
            )
    } else {
        router
    };
    let router = router
        .layer(DefaultBodyLimit::max(limit))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .layer(middleware::from_fn(hardening::security_headers))
        .layer(middleware::from_fn(crate::farm_page::policy))
        .with_state(app);
    (router, safety)
}

async fn guard(State(app): State<Shared>, request: Request, next: Next) -> Response {
    // Counting never holds a lock, so Quit cannot delay a Stop or Cancel.
    let _active = if matches!(*request.method(), Method::POST | Method::DELETE)
        && !matches!(request.uri().path(), "/app/quit" | "/app/printers/restart")
    {
        app.config.app.as_ref().map(crate::app::Session::enter)
    } else {
        None
    };
    normalize_error(guard_in(&app, request, next).await).await
}

async fn farm_page(State(app): State<Shared>) -> Response {
    crate::farm_page::page_for(app.config.app.as_deref()).await
}

async fn update_status(State(app): State<Shared>) -> Response {
    match &app.config.app {
        Some(session) => Json(session.updates.status()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn quit_app(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let Some(session) = &app.config.app else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // A custom header cannot be supplied by a cross-site form. Origin and authentication
    // have already passed the same guard used by printer actions.
    if headers
        .get("x-dutchman-print-app")
        .and_then(|value| value.to_str().ok())
        != Some("quit")
    {
        return (
            StatusCode::FORBIDDEN,
            "Use Quit Dutchman Print on this app's page and confirm it.",
        )
            .into_response();
    }
    if session.busy() {
        return (
            StatusCode::CONFLICT,
            "An action is still in progress. Wait for its result, then quit Dutchman Print again.",
        )
            .into_response();
    }
    let _ = session.quit.send(true);
    Json(serde_json::json!({"message": "Dutchman Print has quit. Prints already running go on. Open Dutchman Print again to return."})).into_response()
}

/// Why this printer's settings must stay as they are for now. It reads the printer's status and
/// sends it nothing. A printer that does not answer can be changed: its address may be wrong.
pub(crate) async fn printer_in_use(app: &Shared, id: &str) -> Option<&'static str> {
    use crate::backend::{JobState, PrinterState};
    static JOB: &str = "This printer has a job that is printing, waiting, or not settled. Finish or cancel that job, then try again.";
    static UNREAD: &str = "Print cannot read its saved jobs, so it does not know whether this printer is in use. Nothing was changed.";
    if initialize(app).await.is_err() {
        return Some(UNREAD);
    }
    if !app.starting().is_empty()
        || app
            .queue
            .lock()
            .await
            .iter()
            .any(|entry| entry.target == id)
    {
        return Some(JOB);
    }
    let jobs: Vec<String> = app.saved.lock().await.keys().cloned().collect();
    for job in jobs {
        match app.raw.job_printer(&job).await {
            Ok(printer) if printer == id => {}
            Ok(_) | Err(Error::NotFound) => continue,
            Err(_) => return Some(UNREAD),
        }
        match app.raw.job(&job).await {
            Ok(job)
                if matches!(
                    job.state,
                    JobState::Done | JobState::Ended | JobState::Cancelled | JobState::Failed
                ) => {}
            Err(Error::NotFound) => {}
            _ => return Some(JOB),
        }
    }
    // Also a print that was not started here: without the printer, Stop would not reach it.
    let status = tokio::time::timeout(Duration::from_secs(8), app.raw.printer(id)).await;
    if matches!(status, Ok(Ok(printer)) if matches!(printer.state, PrinterState::Printing | PrinterState::Paused))
    {
        return Some("This printer is printing. Wait until the print has ended, then try again.");
    }
    // The next start reads the jobs as they are now. If this fails, it restores the old config.
    let _ = checkpoint(app).await;
    None
}

/// Only consulted for an all-simulated setup. No physical printer is read.
pub(crate) async fn demo_removable(app: &Shared) -> bool {
    if initialize(app).await.is_err() {
        return false;
    }
    if !app.queue.lock().await.is_empty() {
        return false;
    }
    let saved = app.saved.lock().await;
    let ids: Vec<_> = saved.keys().map(String::as_str).collect();
    for id in ids {
        match app.raw.job(id).await {
            Ok(job)
                if matches!(
                    job.state,
                    crate::backend::JobState::Done
                        | crate::backend::JobState::Ended
                        | crate::backend::JobState::Cancelled
                        | crate::backend::JobState::Failed
                ) => {}
            _ => return false,
        }
    }
    true
}

async fn normalize_error(mut response: Response) -> Response {
    if response.status().is_client_error() || response.status().is_server_error() {
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 64 << 10)
            .await
            .unwrap_or_default();
        let message = String::from_utf8_lossy(&bytes);
        let message = if message.is_empty() {
            parts.status.canonical_reason().unwrap_or("Request failed")
        } else {
            &message
        };
        let problem =
            crate::error_reply::document(message, parts.extensions.get::<NotSent>().is_some());
        response = (parts.status, Json(problem)).into_response();
        for name in [header::WWW_AUTHENTICATE, header::ALLOW] {
            if let Some(value) = parts.headers.get(&name) {
                response.headers_mut().insert(name, value.clone());
            }
        }
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
/// Set on every request: why the saved files could not be read, if so.
#[derive(Clone)]
struct Unreadable(Option<Problem>);
impl Unreadable {
    fn of(request: &Request) -> bool {
        request
            .extensions()
            .get::<Self>()
            .is_some_and(|state| state.0.is_some())
    }
}
/// Requests needed by Stop and Cancel. The confirmation route refuses other actions
/// when initialization cannot finish; Cancel still requires a tracked job.
fn stop_needs(request: &Request) -> bool {
    let path = request.uri().path();
    match *request.method() {
        Method::GET => path == "/api/v1/printers",
        Method::POST => {
            path == "/api/v1/confirmations"
                || path.starts_with("/api/v1/printers/") && path.ends_with("/stop")
                || path.starts_with("/api/v1/jobs/") && path.ends_with("/cancel")
        }
        _ => false,
    }
}
async fn guard_in(app: &Shared, mut request: Request, next: Next) -> Response {
    if request.uri().path() == "/healthz" && request.method() == Method::GET {
        return next.run(request).await;
    }
    if matches!(*request.method(), Method::POST | Method::DELETE)
        && !crate::own_names::sent_from_here(request.headers(), &app.config.public_origin)
    {
        return (
            StatusCode::FORBIDDEN,
            "Use this server's origin or a configured public origin.",
        )
            .into_response();
    }
    if crate::own_names::plain_form(&request) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            crate::own_names::JSON_ONLY,
        )
            .into_response();
    }
    let gate = slicer_upload::gate(&app.config.slicer_upload, &mut request);
    // A printer's key keeps other sites out as a password does.
    if app.config.login.is_none()
        && !matches!(gate, Gate::Open | Gate::Closed(..))
        && !crate::own_names::known(request.headers(), &app.config)
    {
        return (StatusCode::FORBIDDEN, crate::own_names::REFUSAL).into_response();
    }
    let login = match gate {
        Gate::Closed(status, message) => return (status, message).into_response(),
        // A printer's key replaces the login on the two slicer routes, and nowhere else.
        Gate::Open => None,
        Gate::Other | Gate::Off => app.config.login.as_ref(),
    };
    if let Some((user, password)) = login {
        if !hardening::credentials(request.headers()).is_some_and(|(u, p)| {
            hardening::same(u.as_bytes(), user.as_bytes())
                & hardening::same(p.as_bytes(), password.as_bytes())
        }) {
            return (
                StatusCode::UNAUTHORIZED,
                [(
                    header::WWW_AUTHENTICATE,
                    "Basic realm=\"Dutchman Print\", charset=\"UTF-8\"",
                )],
                "Sign in to use Dutchman Print.",
            )
                .into_response();
        }
    }
    if matches!(gate, Gate::Off) {
        return (
            StatusCode::NOT_FOUND,
            "Uploads from slicers are turned off. To turn them on, add [slicer_upload] to Print's config; see Upload from a slicer in docs/print.md.",
        )
            .into_response();
    }
    if matches!(*request.method(), Method::POST | Method::DELETE)
        && !request.uri().path().starts_with("/app/")
        && !stop_needs(&request)
        && app
            .config
            .app
            .as_ref()
            .and_then(|session| session.printer_form.as_ref())
            .is_some_and(|form| form.removing_demo())
    {
        return (StatusCode::CONFLICT, "The simulated printer is being removed. Wait for Print to start again before preparing or starting another job.").into_response();
    }
    if matches!(*request.method(), Method::POST | Method::DELETE)
        && !request.uri().path().starts_with("/app/")
        && !stop_needs(&request)
        && app
            .config
            .app
            .as_ref()
            .and_then(|session| session.printer_form.as_ref())
            .is_some_and(|form| form.changing())
    {
        return (StatusCode::CONFLICT, "A printer's settings are being changed. Wait for Print to start again, then try again.").into_response();
    }
    // Quit reads no saved state and never expires or forgets a printer file.
    if (request.uri().path() == "/app/quit" || request.uri().path().starts_with("/app/printers"))
        && app.config.app.is_some()
    {
        return next.run(request).await;
    }
    // The page needs none of the saved files, so it opens even when they cannot be read.
    if crate::farm_page::owns(request.uri().path()) {
        return match crate::farm_page::blocked(&app.config) {
            Some(response) => response,
            None => next.run(request).await,
        };
    }
    let unreadable = if stop_needs(&request) {
        prepare_for_stop(app).await.err()
    } else {
        if let Err(problem) = initialize(app).await {
            return problem.into_response();
        }
        // Expiry can forget a job and delete its staged printer file. Reads must
        // leave that work to the periodic worker or an explicit mutation.
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            if let Err(problem) = expire(app).await {
                return problem.into_response();
            }
        }
        None
    };
    request.extensions_mut().insert(Unreadable(unreadable));
    next.run(request).await
}

/// Loads the saved files, but gives up waiting soon enough that a slow or stuck disk, or
/// other requests waiting for it, cannot hold up Stop.
async fn prepare_for_stop(app: &Shared) -> Result<(), Problem> {
    const WAIT: Duration = Duration::from_secs(1);
    let late = || Err(slow_read());
    let loaded = app.initialized.try_lock().ok().map(|loaded| *loaded);
    match loaded {
        // Removing old jobs is left to other requests and the timer.
        Some(true) => return Ok(()),
        Some(false) => {}
        // Another request is loading them.
        None => {
            return tokio::time::timeout(WAIT, initialize(app))
                .await
                .unwrap_or_else(|_| late())
        }
    }
    // This runs on after the wait ends, so a disk that is only slow still loads.
    let shared = app.clone();
    let loading = tokio::spawn(async move { initialize(&shared).await });
    if let Ok(Ok(loaded)) = tokio::time::timeout(WAIT, loading).await {
        return loaded;
    }
    match app.initialized.try_lock() {
        Ok(initialized) if *initialized => Ok(()),
        _ => late(),
    }
}
async fn initialize(app: &App) -> Result<(), Problem> {
    let mut initialized = app.initialized.lock().await;
    if !*initialized {
        app.raw
            .restore_jobs(&app.config.storage.data_dir.join("jobs.json"))
            .await
            .map_err(backend_error)?;
        app.backend
            .restore(&app.config.storage.data_dir.join("safety.json"))
            .await
            .map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message.into()))?;
        match crate::safety::read_state(&app.config.storage.data_dir.join("saved.json")).await {
            Ok(bytes) => {
                let saved: HashMap<String, Saved> =
                    serde_json::from_slice(&bytes).map_err(|_| saved_state_error())?;
                for (id, job) in &saved {
                    crate::validate_job_id(id).map_err(internal)?;
                    crate::validate_job_id(job.folder(id)).map_err(internal)?;
                }
                *app.saved.lock().await = saved;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if crate::safety::is_slow(&e) => return Err(slow_read()),
            Err(_) => return Err(saved_state_error()),
        }
        *app.queue.lock().await = queue::load(app).await?;
        app.backend.poll_history_best_effort(true).await;
        // Listed before the first upload can make a folder; removed without holding up Stop.
        let data = app.config.storage.data_dir.clone();
        // A slow disk leaves them for the next start instead of holding up the first request.
        let listing = tokio::task::spawn_blocking(move || job_folders::orphans(&data));
        let orphans = match tokio::time::timeout(Duration::from_secs(2), listing).await {
            Ok(Ok(orphans)) => orphans,
            _ => Vec::new(),
        };
        tokio::task::spawn_blocking(move || {
            for folder in orphans {
                job_folders::remove(&folder);
            }
        });
        *initialized = true;
    }
    Ok(())
}
/// Saved jobs normally load with the first request. Announcing a print that ended while the
/// service was down cannot wait for one.
fn spawn_initialize(app: &Shared) {
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        while let Some(app) = weak.upgrade() {
            if initialize(&app).await.is_ok() {
                break;
            }
            drop(app);
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}
fn spawn_expiry(app: &Shared) {
    // Expiry shares queue membership locking, so queued inputs cannot be deleted
    // by the old folder-age cleanup while waiting for an operator.
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(300)).await;
            let Some(app) = weak.upgrade() else { break };
            let initialized = *app.initialized.lock().await;
            if initialized {
                let _ = expire(&app).await;
                checkpoint_expiry(&app).await;
            }
        }
    });
}

async fn checkpoint_expiry(app: &App) {
    if app.expiry_dirty.load(std::sync::atomic::Ordering::SeqCst) {
        let _ = checkpoint(app).await;
    }
}

/// A save that fails or runs out of time is tried again on the next expiry tick.
async fn checkpoint(app: &App) -> Result<(), Problem> {
    let mut observation =
        crate::save_health::WriteObservation::new(&app.config.storage.data_dir.join("jobs.json"));
    app.expiry_dirty
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let result = save_state(app).await;
    if result.is_ok() {
        app.expiry_dirty
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    observation.succeeded = result.is_ok();
    result
}
async fn save_state(app: &App) -> Result<(), Problem> {
    let _write = app.actions.lock().await;
    app.raw
        .persist_jobs(&app.config.storage.data_dir.join("jobs.json"))
        .await
        .map_err(backend_error)?;
    app.backend
        .save(&app.config.storage.data_dir.join("safety.json"))
        .await
        .map_err(internal)?;
    write_saved(app).await
}
/// The caller holds the `actions` lock.
async fn write_saved(app: &App) -> Result<(), Problem> {
    let saved = app.saved.lock().await;
    let bytes = serde_json::to_vec(&*saved).map_err(internal)?;
    crate::safety::write_state(&app.config.storage.data_dir.join("saved.json"), &bytes)
        .await
        .map_err(internal)
}
// Stop and Cancel have already reached the backend; a stalled disk must not
// hide their outcome from the caller indefinitely.
async fn action_checkpoint(app: &App, action: &str) -> Result<(), Problem> {
    if matches!(action, "stop" | "cancel") {
        tokio::time::timeout(std::time::Duration::from_secs(3), checkpoint(app))
            .await
            .map_err(internal)?
    } else {
        checkpoint(app).await
    }
}
async fn challenge(
    State(app): State<Shared>,
    Extension(Unreadable(unreadable)): Extension<Unreadable>,
    Json(intent): Json<Intent>,
) -> Result<impl IntoResponse, Problem> {
    let backend = match unreadable {
        Some(_) if matches!(intent.action.as_str(), "stop" | "cancel") => &app.stateless,
        Some(problem) => return Err(problem),
        None => &app.backend,
    };
    let challenge = app
        .confirmations
        .issue_with_clock(
            backend,
            intent,
            app.config.clock.as_ref(),
            app.config.confirmation_ttl,
        )
        .await
        .map_err(backend_error)?;
    Ok((StatusCode::CREATED, Json(challenge)))
}

async fn expire(app: &App) -> Result<(), Problem> {
    let Ok(_expiry) = app.expiring.try_lock() else {
        return Ok(());
    };
    let now = app.config.clock.now();
    // A queue preparation or dispatch must never delay another printer's Stop.
    // Expiry can safely wait until the next request.
    let Ok(queue) = app.queue.try_lock() else {
        return Ok(());
    };
    let saved = app.saved.lock().await;
    let ids: Vec<_> = saved
        .iter()
        .filter(|(_, value)| now.saturating_sub(value.created) > app.config.storage.keep)
        .map(|(id, _)| id.clone())
        .collect();
    drop(saved);
    if ids.is_empty() {
        return Ok(());
    }
    for id in ids {
        if queue
            .iter()
            .any(|e| e.job == id || e.prepared.as_deref() == Some(&id))
        {
            continue;
        }
        match app.raw.job(&id).await {
            Ok(job)
                if matches!(
                    job.state,
                    crate::backend::JobState::Printing | crate::backend::JobState::Paused
                ) =>
            {
                continue
            }
            Err(Error::NotFound) => {}
            Err(_) => continue,
            _ => {}
        }
        // Set before mutation: even a partially failed forget must be retried.
        app.expiry_dirty
            .store(true, std::sync::atomic::Ordering::SeqCst);
        app.backend.forget(&id).await.map_err(backend_error)?;
        // Copies share one folder: the last job that uses it takes it along. The held queue
        // lock keeps new copies from being added meanwhile.
        let unused = {
            let saved = app.saved.lock().await;
            let folder = saved.get(&id).map_or(id.as_str(), |job| job.folder(&id));
            let shared = saved
                .iter()
                .any(|(other, job)| *other != id && job.folder(other) == folder);
            (!shared).then(|| folder.to_owned())
        };
        if let Some(folder) = unused {
            let _ = tokio::fs::remove_dir_all(
                crate::job_dir(&app.config.storage.data_dir, &folder).map_err(internal)?,
            )
            .await;
        }
        app.saved.lock().await.remove(&id);
    }
    Ok(())
}

fn with_save_health(app: &App, mut report: serde_json::Value) -> serde_json::Value {
    if let Some(at) = app.save_health.failed_at() {
        if let Some(object) = report.as_object_mut() {
            object.insert("last_save_failed_at".into(), at.into());
        }
    }
    report
}
async fn health(State(app): State<Shared>) -> Json<serde_json::Value> {
    // Openers on this computer recognize their own service, and one an update left behind.
    let report = match &app.config.app {
        Some(session) => serde_json::json!({"service": "dutchman-print", "api": 1,
            "app": session.id, "version": env!("CARGO_PKG_VERSION")}),
        None => serde_json::json!({"service": "dutchman-print", "api": 1}),
    };
    Json(with_save_health(&app, report))
}
fn printer_reports(
    app: &App,
    printers: Vec<crate::backend::Printer>,
) -> Result<Json<Vec<serde_json::Value>>, Problem> {
    printers
        .into_iter()
        .map(|printer| {
            let tracked = app.raw.tracked_job(&printer);
            serde_json::to_value(printer)
                .map(|mut report| {
                    if let (Some(id), Some(object)) = (tracked, report.as_object_mut()) {
                        object.insert("tracked_job_id".into(), id.into());
                    }
                    with_save_health(app, report)
                })
                .map_err(internal)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Json)
}
async fn printers(
    State(app): State<Shared>,
    Extension(Unreadable(unreadable)): Extension<Unreadable>,
) -> Result<impl IntoResponse, Problem> {
    let Some((_, problem)) = unreadable else {
        return printer_reports(&app, app.backend.printers().await.map_err(backend_error)?);
    };
    let mut printers = app.stateless.printers().await.map_err(backend_error)?;
    for printer in &mut printers {
        printer.controls.retain(|control| control == "stop");
        let busy = matches!(
            printer.state,
            crate::backend::PrinterState::Printing | crate::backend::PrinterState::Paused
        );
        printer.detail = Some(if busy && printer.controls.is_empty() {
            format!("{problem} Until then, stop a print at the printer itself.")
        } else {
            format!("{problem} Until then only Stop works.")
        });
    }
    printer_reports(&app, printers)
}
/// Reads the backend directly, like the command line: no safety state, locks, or actions.
async fn checklist(
    State(app): State<Shared>,
    Path(id): Path<String>,
) -> Result<Json<crate::check::Report>, Problem> {
    use crate::check::Failure;
    let report = crate::check::read(app.raw.as_ref(), &id, None).await;
    report.map(Json).map_err(|failure| match failure {
        // Configuration refuses such ids, so no printer can have one.
        Failure::Id => backend_error(Error::NotFound),
        Failure::Backend(error) => backend_error(error),
        Failure::Timeout => (StatusCode::SERVICE_UNAVAILABLE, failure.to_string().into()),
        Failure::Files(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            failure.to_string().into(),
        ),
    })
}
async fn job(State(app): State<Shared>, Path(id): Path<String>) -> Result<Json<Job>, Problem> {
    Ok(Json(app.backend.job(&id).await.map_err(backend_error)?))
}
async fn create(State(app): State<Shared>, request: Request) -> Result<impl IntoResponse, Problem> {
    let job = create_job(&app, request).await?;
    Ok((StatusCode::CREATED, Json(job)))
}
/// Receives, checks, and prepares one job. A refused or dropped upload leaves no folder.
async fn create_job(app: &Shared, request: Request) -> Result<Job, Problem> {
    if app.saved.lock().await.len() >= 5000 {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many saved jobs. Wait for jobs to expire.".into(),
        ));
    }
    let _upload = app.uploads.try_acquire().map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server is receiving too many uploads. Try again later.".into(),
        )
    })?;
    let storage = app.config.storage.clone();
    tokio::task::spawn_blocking(move || {
        hardening::check_storage(&storage.data_dir, storage.max_data, storage.min_free)
    })
    .await
    .map_err(internal)?
    .map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server has too little storage for a new job. Try again after saved jobs expire."
                .into(),
        )
    })?;
    let id = crate::new_job_id().map_err(internal)?;
    let dir = crate::job_dir(&app.config.storage.data_dir, &id).map_err(internal)?;
    let folder = job_folders::Unfinished::new(app.clone(), &id, &dir);
    folder.make().await.map_err(internal)?;
    let result = create_in(app, &id, &dir, request, &folder).await;
    if result.is_err() {
        let _ = app.backend.forget(&id).await;
        let removed = dir.clone();
        let _ = tokio::task::spawn_blocking(move || job_folders::remove(&removed)).await;
    }
    folder.keep();
    result
}
fn too_big(model: ModelKind) -> Problem {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "The upload is too big. Choose a smaller {} file.",
            model.label()
        )
        .into(),
    )
}

fn job_field(
    fields: &mut HashMap<String, String>,
    key: String,
    value: String,
) -> Result<(), Problem> {
    if !matches!(
        key.as_str(),
        "printer" | "printer_profile" | "print_profile" | "filament_profile" | "name" | "plate"
    ) || fields.contains_key(&key)
    {
        return Err(bad("Use each documented job field once."));
    }
    if value.len() > 256 {
        return Err(bad("Job fields are limited to 256 bytes of plain text."));
    }
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(bad("Use nonempty plain text job fields."));
    }
    if matches!(
        key.as_str(),
        "printer_profile" | "print_profile" | "filament_profile"
    ) {
        crate::backend::validate_profile_name(&value).map_err(bad)?;
    }
    fields.insert(key, value);
    Ok(())
}

fn validation_error(error: crate::upload::CheckError) -> Problem {
    let status = if error.storage {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, error.message.into())
}

/// An upload that breaks off is the sender's problem, never a fault in this service.
fn upload_error(error: &axum::extract::multipart::MultipartError, message: &str) -> Problem {
    let status = match error.status() {
        status if status.is_server_error() => StatusCode::BAD_REQUEST,
        status => status,
    };
    (status, message.into())
}

/// The shared name cleanup cuts long names, which would drop the ending too. Shorten the
/// name in front of the ending instead.
fn upload_name(original: &str) -> String {
    let name = upload::safe_name(original);
    let original = original.trim();
    let (stem, ending) = crate::upload::split_ending(original);
    if ending.is_empty() || original.chars().count() <= 196 {
        return name;
    }
    let stem: String = upload::safe_name(stem).chars().take(196).collect();
    format!("{stem}{ending}")
}

async fn create_in(
    app: &App,
    id: &str,
    dir: &std::path::Path,
    mut request: Request,
    folder: &Arc<job_folders::Unfinished>,
) -> Result<Job, Problem> {
    let mut slicer = request.extensions_mut().remove::<slicer_upload::Form>();
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let raw = match content_type.as_str() {
        "model/3mf" | "application/vnd.ms-package.3dmanufacturing-3dmodel+xml" => {
            Some(ModelKind::ThreeMf)
        }
        "model/stl" => Some(ModelKind::Stl),
        "text/x.gcode" => Some(ModelKind::Gcode),
        "application/x-bgcode" => Some(ModelKind::Bgcode),
        _ => None,
    };
    if slicer.is_some() && content_type != "multipart/form-data" {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Send the sliced file as multipart/form-data, in a field named file.".into(),
        ));
    }
    // A form names its file later.
    let mut model = raw.unwrap_or(ModelKind::ThreeMf);
    let mut path = dir.join(model.file_name());
    let mut fields = HashMap::new();
    let mut filename = None;
    if raw.is_some() {
        let Query(query) = Query::<Vec<(String, String)>>::try_from_uri(request.uri())
            .map_err(|_| bad("Cannot read the job query fields."))?;
        for (key, value) in query {
            job_field(&mut fields, key, value)?;
        }
        let mut body = request.into_body();
        use http_body_util::BodyExt as _;
        let mut file = tokio::fs::File::create(&path).await.map_err(internal)?;
        let mut total = 0u64;
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| bad("Cannot read the file upload."))?;
            if let Ok(chunk) = frame.into_data() {
                total = total.saturating_add(chunk.len() as u64);
                if total > app.config.storage.max_upload {
                    return Err(too_big(model));
                }
                file.write_all(&chunk).await.map_err(internal)?;
            }
        }
        file.flush().await.map_err(internal)?;
        filename = Some(model.file_name().to_owned());
    } else {
        if content_type != "multipart/form-data" {
            return Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Send a 3MF body with Content-Type: model/3mf, an STL body with Content-Type: model/stl, sliced G-code with Content-Type: text/x.gcode, binary G-code with Content-Type: application/x-bgcode, or use multipart/form-data.".into(),
            ));
        }
        let mut form = Multipart::from_request(request, &())
            .await
            .map_err(|_| bad("Cannot read the multipart upload."))?;
        let mut total = 0u64;
        while let Some(mut field) = form
            .next_field()
            .await
            .map_err(|err| upload_error(&err, "Cannot read the multipart upload."))?
        {
            let key = field.name().unwrap_or_default().to_owned();
            if key == "file" {
                if filename.is_some() {
                    return Err(bad("Choose exactly one .3mf file."));
                }
                let name = upload_name(
                    field
                        .file_name()
                        .ok_or_else(|| bad("Choose one .3mf file."))?,
                );
                let named = std::path::Path::new(&name);
                model = ModelKind::from_name(named)
                    .ok_or_else(|| bad("Choose one .3mf, .stl, .gcode, or .bgcode file."))?;
                path = dir.join(model.file_name());
                filename = Some(name);
                let mut file = tokio::fs::File::create(&path).await.map_err(internal)?;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|err| upload_error(&err, "Cannot read the file upload."))?
                {
                    total = total.saturating_add(chunk.len() as u64);
                    if total > app.config.storage.max_upload {
                        return Err(too_big(model));
                    }
                    file.write_all(&chunk).await.map_err(internal)?;
                }
                file.flush().await.map_err(internal)?;
            } else {
                let mut bytes = Vec::new();
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|err| upload_error(&err, "Cannot read a job field."))?
                {
                    if bytes.len().saturating_add(chunk.len()) > 256 {
                        return Err(bad("Job fields are limited to 256 bytes of plain text."));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if let Some(form) = slicer.as_mut() {
                    form.field(&key, &bytes);
                    continue;
                }
                let value =
                    String::from_utf8(bytes).map_err(|_| bad("Use plain UTF-8 job fields."))?;
                job_field(&mut fields, key, value)?;
            }
        }
    }
    if let Some(form) = &slicer {
        form.check_start()
            .map_err(|message| (StatusCode::CONFLICT, message.into()))?;
        fields.insert("printer".into(), form.printer.clone());
    }
    let name = fields
        .remove("name")
        .or(filename.clone())
        .ok_or_else(|| bad("Choose one .3mf file."))?;
    if !path.is_file() {
        return Err(bad("Choose one .3mf file."));
    }
    let printer = fields
        .remove("printer")
        .ok_or_else(|| bad("Choose a printer."))?;
    let options = Options {
        name: Some(name),
        printer_profile: fields.remove("printer_profile"),
        print_profile: fields.remove("print_profile"),
        filament_profile: fields.remove("filament_profile"),
        plate: fields
            .remove("plate")
            .map(|value| crate::sliced::plate_field(&value))
            .transpose()
            .map_err(bad)?,
    };
    if slicer.is_some() {
        let takes_gcode = app.backend.check_gcode(&printer, &options).is_ok();
        slicer_upload::Form::check_kind(model, takes_gcode).map_err(bad)?;
    }
    match model {
        ModelKind::ThreeMf => Ok(()),
        ModelKind::Stl => app.backend.check_stl(&printer, &options),
        ModelKind::Gcode => app.backend.check_gcode(&printer, &options),
        ModelKind::Bgcode => app.backend.check_bgcode(&printer, &options),
    }
    .map_err(backend_error)?;
    let checked = path.clone();
    let scratch = dir.join("check");
    let limits = app.config.storage.zip;
    let writing = folder.clone();
    // Unpacked binary G-code is large, so its run starts before the file is unpacked.
    let run = match model {
        ModelKind::Bgcode => Some(app.runs.acquire().await.map_err(internal)?),
        _ => None,
    };
    let turn = crate::upload::unpack_turn(model).await;
    tokio::task::spawn_blocking(move || {
        let _writing = writing;
        let _turn = turn;
        crate::upload::check_model_for_service(model, &checked, &scratch, limits)?;
        if slicer.is_some() {
            slicer_upload::Form::check_sliced(model, &checked)?;
        }
        Ok(())
    })
    .await
    .map_err(internal)?
    .map_err(validation_error)?;
    let _run = match run {
        Some(run) => run,
        None => app.runs.acquire().await.map_err(internal)?,
    };
    let estimate = app
        .backend
        .prepare(id, &path, &printer, options.clone())
        .await
        .map_err(backend_error)?;
    if let Some(filename) = filename {
        app.backend
            .history_source(id, &filename)
            .await
            .map_err(backend_error)?;
    }
    let preview = keep_preview(estimate.preview, dir).await;

    let mut saved = app.saved.lock().await;
    if saved.len() >= 5000 {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many saved jobs. Wait for jobs to expire.".into(),
        ));
    }
    saved.insert(
        id.into(),
        Saved {
            created: app.config.clock.now(),
            preview,
            options,
            files: None,
        },
    );
    drop(saved);
    folder.keep();
    checkpoint(app).await?;
    app.backend.job(id).await.map_err(backend_error)
}

/// Keeps a prepared job's preview image in its folder, or none when it cannot be read.
async fn keep_preview(source: Option<PathBuf>, dir: &std::path::Path) -> Option<PathBuf> {
    use tokio::io::AsyncReadExt as _;
    let source = source?;
    // A backend preview must never invalidate an already prepared job.
    let target = dir.join("preview.png");
    let copied = async {
        let file = tokio::fs::File::open(source).await.ok()?;
        if file.metadata().await.ok()?.len() > 16 << 20 {
            return None;
        }
        let mut bytes = Vec::new();
        file.take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() > 16 << 20 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        tokio::fs::write(&target, bytes).await.ok()?;
        Some(target)
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), copied)
        .await
        .ok()
        .flatten()
}

async fn preview(State(app): State<Shared>, Path(id): Path<String>) -> Result<Response, Problem> {
    let saved = app.saved.lock().await;
    let folder = saved
        .get(&id)
        .filter(|saved| saved.preview.is_some())
        .ok_or_else(|| (StatusCode::NOT_FOUND, "This job has no preview.".into()))?
        .folder(&id);
    let path = crate::job_dir(&app.config.storage.data_dir, folder)
        .map_err(bad)?
        .join("preview.png");
    let metadata = tokio::fs::metadata(&path).await.map_err(internal)?;
    if metadata.len() > 16 << 20 {
        return Err(internal("preview too big"));
    }
    use tokio::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    tokio::fs::File::open(&path)
        .await
        .map_err(internal)?
        .take((16 << 20) + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(internal)?;
    if bytes.len() > 16 << 20 {
        return Err(internal("preview too big"));
    }
    Ok(([(header::CONTENT_TYPE, "image/png")], bytes).into_response())
}

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    confirmation: Option<String>,
}
fn confirmation_header(headers: &HeaderMap) -> Result<&str, Problem> {
    let error = || {
        (
            StatusCode::FORBIDDEN,
            "This action needs confirmation in SolidCraft (or --yes on the command line).".into(),
        )
    };
    let values: Vec<_> = headers.get_all("Plugin-Confirmation").iter().collect();
    if values.len() != 1 {
        return Err(error());
    }
    let token = values
        .first()
        .and_then(|v| v.to_str().ok())
        .ok_or_else(error)?;
    if token.len() != 64
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(error());
    }
    Ok(token)
}
async fn confirm(
    app: &App,
    headers: &HeaderMap,
    request: Request,
    action: &str,
    id: &str,
) -> Result<crate::confirmation::Observation, Problem> {
    let backend = if Unreadable::of(&request) {
        &app.stateless
    } else {
        &app.backend
    };
    let target = if matches!(action, "start" | "cancel") {
        backend
            .job_printer(id)
            .await
            .map(|printer| (printer, Some(id.into())))
    } else {
        Ok((id.into(), None))
    };
    if let Ok((printer, _)) = &target {
        backend
            .check_action(printer, action)
            .map_err(backend_error)?;
    }
    let error = || {
        (
            StatusCode::FORBIDDEN,
            "This action needs confirmation in SolidCraft (or --yes on the command line).".into(),
        )
    };
    let token = confirmation_header(headers)?;
    let Query(query) = Query::<Confirmation>::try_from_uri(request.uri())
        .map_err(|_| bad("Use a confirmation id."))?;
    let bytes = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .map_err(|_| bad("Use a small confirmation body."))?;
    let body: Confirmation = if bytes.is_empty() {
        Confirmation::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| bad("Use a confirmation id in JSON."))?
    };
    if query.confirmation.is_some() && body.confirmation.is_some() {
        return Err(bad("Send confirmation once."));
    }
    let challenge = query.confirmation.or(body.confirmation).ok_or_else(error)?;
    let (printer, job) = target.map_err(backend_error)?;
    app.confirmations
        .consume(
            backend,
            &challenge,
            &Intent {
                action: action.into(),
                printer,
                job,
            },
            Some(token),
            app.config.clock.confirmation_now(),
        )
        .await
        .map_err(backend_error)
}
async fn action(
    app: &App,
    id: &str,
    headers: HeaderMap,
    request: Request,
    action: &str,
) -> Result<Json<Job>, Problem> {
    let unreadable = Unreadable::of(&request);
    confirm(app, &headers, request, action, id).await?;
    if unreadable && action == "cancel" {
        // As with Stop, preserve damaged or still-loading files. The shared raw
        // backend retains job identity checks and command deduplication.
        let job = app.stateless.cancel(id).await.map_err(backend_error)?;
        crate::log_action(action, &job);
        return Ok(Json(job));
    }
    let result = match action {
        "start" => app.backend.start(id).await,
        "cancel" => app.backend.cancel(id).await,
        "pause" => app.backend.pause(id).await,
        _ => app.backend.resume(id).await,
    };
    let saved = action_checkpoint(app, action).await;
    let job = result.map_err(backend_error)?;
    saved.map_err(|_| sent_action_save_error(action))?;
    crate::log_action(action, &job);
    Ok(Json(job))
}
async fn start(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Job>, Problem> {
    let _claim = claim(&app, &id).await?;
    action(&app, &id, headers, request, "start").await
}
/// A direct start under way, until it is answered or its request goes away.
async fn claim(app: &Shared, id: &str) -> Result<Starting, Problem> {
    let queue = app.queue.lock().await;
    if queue
        .iter()
        .any(|e| e.job == id || e.prepared.as_deref() == Some(id))
    {
        return Err((
            StatusCode::CONFLICT,
            "This job belongs to the queue. Use queue dispatch.".into(),
        ));
    }
    // Claimed before the queue is free again, so a job is never queued and started at once.
    Ok(Starting::new(app, id))
}
struct Starting {
    app: Shared,
    id: String,
}
impl Starting {
    fn new(app: &Shared, id: &str) -> Self {
        app.starting().push(id.into());
        Self {
            app: app.clone(),
            id: id.into(),
        }
    }
}
impl Drop for Starting {
    fn drop(&mut self) {
        let mut starting = self.app.starting();
        if let Some(at) = starting.iter().position(|id| *id == self.id) {
            starting.swap_remove(at);
        }
    }
}
impl App {
    fn starting(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.starting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn is_starting(&self, id: &str) -> bool {
        self.starting().iter().any(|started| started == id)
    }
}
async fn cancel(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Job>, Problem> {
    action(&app, &id, headers, request, "cancel").await
}
async fn pause(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Job>, Problem> {
    action(&app, &id, headers, request, "pause").await
}
async fn resume(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Job>, Problem> {
    action(&app, &id, headers, request, "resume").await
}
async fn clear(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<StatusCode, Problem> {
    confirm(&app, &headers, request, "clear", &id).await?;
    app.backend.clear(&id).await.map_err(backend_error)?;
    checkpoint(&app).await?;
    crate::log_clear(&id);
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(
    State(app): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<crate::backend::Printer>, Problem> {
    let unreadable = Unreadable::of(&request);
    let observed = confirm(&app, &headers, request, "stop", &id).await?;
    let identity = observed
        .job_id
        .as_deref()
        .ok_or_else(|| bad("Read a live job before stopping."))?;
    let name = observed.job_name.as_deref().unwrap_or_default();
    if unreadable {
        // Save nothing: that would replace the files someone has to repair.
        let stopped = app
            .stateless
            .stop(&id, identity, name, observed.job_path.as_deref())
            .await;
        crate::log_stop(&id, stopped.is_ok()).await;
        return Ok(Json(stopped.map_err(backend_error)?));
    }
    let result = app
        .backend
        .stop(&id, identity, name, observed.job_path.as_deref())
        .await;
    let saved = action_checkpoint(&app, "stop").await;
    crate::log_stop(&id, result.is_ok()).await;
    let printer = result.map_err(backend_error)?;
    saved.map_err(|_| sent_action_save_error("stop"))?;
    Ok(Json(printer))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    printer: Option<String>,
    outcome: Option<String>,
    since: Option<String>,
    limit: Option<usize>,
    format: Option<String>,
}

async fn refresh_history(app: &Shared) -> Result<(), Problem> {
    app.backend.flush_history().await;
    app.backend.poll_history(false).await.map_err(backend_error)
}

async fn history(
    State(app): State<Shared>,
    Query(q): Query<HistoryQuery>,
) -> Result<axum::response::Response, Problem> {
    use axum::response::IntoResponse as _;
    let csv = match q.format.as_deref() {
        None | Some("json") => false,
        Some("csv") => true,
        Some(_) => return Err(bad("Choose a history format: json or csv.")),
    };
    let filter = crate::history::Filter {
        printer: q.printer,
        outcome: q.outcome,
        since: q.since,
        limit: q.limit,
    };
    filter.validate().map_err(bad)?;
    refresh_history(&app).await?;
    let records = crate::history::query(&app.config.storage.data_dir, &filter)
        .await
        .map_err(backend_error)?;
    if csv {
        let headers = [(axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8")];
        return Ok((headers, crate::history::csv(&records)).into_response());
    }
    Ok(Json(records).into_response())
}

async fn history_summary(
    State(app): State<Shared>,
    Query(filter): Query<crate::history::SummaryFilter>,
) -> Result<Json<crate::history::Summary>, Problem> {
    crate::history::Filter::from(filter.clone())
        .validate()
        .map_err(bad)?;
    refresh_history(&app).await?;
    Ok(Json(
        crate::history::summary(&app.config.storage.data_dir, &filter)
            .await
            .map_err(backend_error)?,
    ))
}

#[path = "demo_print.rs"]
mod demo_print;
#[path = "job_folders.rs"]
pub(crate) mod job_folders;
#[path = "queue.rs"]
mod queue;
#[path = "slicer_routes.rs"]
mod slicer_routes;
#[path = "waiting.rs"]
mod waiting;

#[doc(hidden)]
pub fn fuzz_queue(bytes: &[u8]) {
    queue::fuzz_queue(bytes);
}

#[doc(hidden)]
pub fn fuzz_headers(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let mut headers = HeaderMap::new();
    for line in data.split(|b| *b == b'\n').take(32) {
        if let Ok(value) = axum::http::HeaderValue::from_bytes(line) {
            headers.append("plugin-confirmation", value);
        }
    }
    let _ = confirmation_header(&headers);
    let _ = serde_json::from_slice::<Confirmation>(data);
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn header_fuzz_helper_accepts_synthetic_values_without_panicking() {
        fuzz_headers(b"synthetic\nsecond\ninvalid\x00value");
        fuzz_headers(&[]);
    }

    /// A test keeps its own folder.
    fn kept(app: &Shared, dir: &tempfile::TempDir) -> Arc<job_folders::Unfinished> {
        let folder = job_folders::Unfinished::new(app.clone(), "synthetic", dir.path());
        folder.keep();
        folder
    }
    pub(super) fn app(dir: &std::path::Path) -> Shared {
        app_with(dir, Arc::new(crate::backend::coverage_tests::Bare))
    }
    pub(super) fn app_with(dir: &std::path::Path, raw: Arc<dyn Backend>) -> Shared {
        Arc::new(App {
            backend: Arc::new(crate::safety::Safety::new(raw.clone())),
            stateless: Arc::new(crate::safety::Safety::new(raw.clone())),
            starting: Default::default(),
            raw,
            initialized: Mutex::new(true),
            actions: Mutex::new(()),
            expiring: Mutex::new(()),
            expiry_dirty: std::sync::atomic::AtomicBool::new(false),
            save_health: crate::save_health::SaveHealth::register(dir),
            config: ServerConfig {
                storage: StorageConfig {
                    data_dir: dir.to_owned(),
                    min_free: 0,
                    ..StorageConfig::default()
                },
                ..ServerConfig::default()
            },
            confirmations: Confirmations::new(None),
            saved: Mutex::new(HashMap::new()),
            queue: Mutex::new(Vec::new()),
            uploads: Semaphore::new(1),
            runs: Semaphore::new(1),
        })
    }
    #[tokio::test(start_paused = true)]
    async fn checklist_timeout_is_service_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let app = app_with(
            dir.path(),
            Arc::new(crate::backend::coverage_tests::Matching { stall: true }),
        );
        let error = checklist(State(app), Path("p".into())).await.err().unwrap();
        assert_eq!(
            error,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                crate::check::Failure::Timeout.to_string().into()
            )
        );
    }
    #[tokio::test]
    async fn expiry_removes_missing_jobs_but_retains_unavailable_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        Arc::get_mut(&mut app).unwrap().config.storage.keep = Duration::ZERO;
        for id in ["d".repeat(32), "e".repeat(32)] {
            app.saved.lock().await.insert(
                id,
                Saved {
                    options: Options::default(),
                    created: Duration::ZERO,
                    preview: None,
                    files: None,
                },
            );
        }
        expire(&app).await.unwrap();
        let saved = app.saved.lock().await;
        assert!(!saved.contains_key(&"d".repeat(32)));
        assert!(saved.contains_key(&"e".repeat(32)));
    }
    /// The sender can go away in the very moment the folder is being made.
    #[test]
    fn an_upload_dropped_while_its_folder_is_made_leaves_no_folder() {
        // One thread for file work, so that the test decides when the folder is made.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let data = tempfile::tempdir().unwrap();
            let config = toml::from_str(
                "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\n",
            )
            .unwrap();
            let clock = Arc::new(crate::simulated::SystemClock::default());
            let raw = Arc::new(crate::simulated::Simulated::new(config, clock).unwrap());
            let app = app_with(data.path(), raw);
            let id = "b".repeat(32);
            let dir = data.path().join(&id);
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let busy = tokio::task::spawn_blocking(move || wait.recv());
            let folder = job_folders::Unfinished::new(app, &id, &dir);
            let making = tokio::spawn(async move { folder.make().await });
            tokio::time::sleep(Duration::from_millis(50)).await;
            making.abort();
            assert!(making.await.unwrap_err().is_cancelled());
            assert!(!dir.exists());
            go.send(()).unwrap();
            busy.await.unwrap().unwrap();
            // This runs after the folder was made.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            let gone = async {
                while dir.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), gone)
                .await
                .expect("the folder stayed");
        });
    }
    #[tokio::test]
    async fn binary_gcode_takes_its_run_before_it_is_unpacked() {
        let dir = tempfile::tempdir().unwrap();
        let config = toml::from_str(
            "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\n",
        )
        .unwrap();
        let clock = Arc::new(crate::simulated::SystemClock::default());
        let raw = Arc::new(crate::simulated::Simulated::new(config, clock).unwrap());
        let app = app_with(dir.path(), raw);
        let run = app.runs.acquire().await.unwrap();
        let request = Request::builder()
            .uri("/?printer=demo")
            .header(header::CONTENT_TYPE, "application/x-bgcode")
            .body(axum::body::Body::from("GCDE"))
            .unwrap();
        let id = "a".repeat(32);
        let folder = kept(&app, &dir);
        let mut create = std::pin::pin!(create_in(&app, &id, dir.path(), request, &folder));
        // The broken file is not even read while every run is taken.
        let wait = Duration::from_millis(200);
        assert!(tokio::time::timeout(wait, &mut create).await.is_err());
        drop(run);
        assert_eq!(create.await.err().unwrap().0, StatusCode::BAD_REQUEST);
    }
    #[tokio::test]
    async fn truncated_multipart_fields_report_read_failures() {
        for (disposition, message) in [
            (
                "name=\"file\"; filename=\"part.3mf\"",
                "Cannot read the file upload.",
            ),
            ("name=\"name\"", "Cannot read a job field."),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path());
            let request = Request::builder()
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
                .body(axum::body::Body::from(format!(
                    "--test\r\nContent-Disposition: form-data; {disposition}\r\n\r\ntruncated"
                )))
                .unwrap();
            let error = create_in(
                &app,
                &"a".repeat(32),
                dir.path(),
                request,
                &kept(&app, &dir),
            )
            .await
            .unwrap_err();
            assert_eq!(error, bad(message));
            assert!(app.saved.lock().await.is_empty());
        }
    }
    #[tokio::test]
    async fn expiry_save_retries_after_failure_then_stops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        std::fs::write(&root, b"blocked").unwrap();
        let app = app(&root);
        app.expiry_dirty
            .store(true, std::sync::atomic::Ordering::SeqCst);
        checkpoint_expiry(&app).await;
        assert!(app.expiry_dirty.load(std::sync::atomic::Ordering::SeqCst));
        assert!(health(State(app.clone())).await.0["last_save_failed_at"].is_u64());
        // Move the synthetic blocker aside without deleting it.
        std::fs::rename(&root, dir.path().join("blocker")).unwrap();
        std::fs::create_dir(&root).unwrap();
        checkpoint_expiry(&app).await;
        assert!(!app.expiry_dirty.load(std::sync::atomic::Ordering::SeqCst));
        assert!(health(State(app.clone()))
            .await
            .0
            .get("last_save_failed_at")
            .is_none());
        let before = crate::safety::state_write_count(&root.join("saved.json"));
        assert_eq!(before, 1);
        checkpoint_expiry(&app).await;
        assert_eq!(
            crate::safety::state_write_count(&root.join("saved.json")),
            before
        );
    }

    // Exercise the same handlers and timer as the service, without network I/O.
    async fn action_save_retry(action_name: &str, stall: bool) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        std::fs::create_dir(&root).unwrap();
        let config = toml::from_str(
            "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\nexternal_job='Synthetic part'\n",
        ).unwrap();
        let raw = Arc::new(
            crate::simulated::Simulated::new(
                config,
                Arc::new(crate::simulated::SystemClock::default()),
            )
            .unwrap(),
        );
        let app = app_with(&root, raw.clone());
        let id = "a".repeat(32);
        app.saved.lock().await.insert(
            id.clone(),
            Saved {
                options: Options::default(),
                created: app.config.clock.now(),
                preview: None,
                files: None,
            },
        );
        if action_name == "cancel" {
            let input = dir.path().join("synthetic.3mf");
            std::fs::write(&input, b"synthetic input").unwrap();
            raw.prepare(&id, &input, "demo", Options::default())
                .await
                .unwrap();
        }
        let challenge = app
            .confirmations
            .issue_with_clock(
                &app.backend,
                Intent {
                    action: action_name.into(),
                    printer: "demo".into(),
                    job: (action_name == "cancel").then(|| id.clone()),
                },
                app.config.clock.as_ref(),
                app.config.confirmation_ttl,
            )
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("Plugin-Confirmation", "b".repeat(64).parse().unwrap());
        let request = Request::builder()
            .uri(format!("/?confirmation={}", challenge.id))
            .body(axum::body::Body::empty())
            .unwrap();
        // A regular file in place of the storage folder fails portably.
        if !stall {
            std::fs::rename(&root, dir.path().join("old-state")).unwrap();
            std::fs::write(&root, b"blocked").unwrap();
        }
        let lock = if stall {
            Some(app.actions.lock().await)
        } else {
            None
        };
        let before = tokio::time::Instant::now();
        let reply = tokio::time::timeout(Duration::from_secs(10), async {
            if action_name == "stop" {
                stop(State(app.clone()), Path("demo".into()), headers, request)
                    .await
                    .map(|_| ())
            } else {
                action(&app, &id, headers, request, "cancel")
                    .await
                    .map(|_| ())
            }
        })
        .await
        .unwrap();
        assert_eq!(reply.unwrap_err(), sent_action_save_error(action_name));
        let health_report = health(State(app.clone())).await.0;
        assert!(health_report["last_save_failed_at"].is_u64());
        let reports = printer_reports(&app, raw.printers().await.unwrap())
            .unwrap()
            .0;
        assert!(!reports.is_empty());
        for report in reports {
            assert_eq!(
                report["last_save_failed_at"],
                health_report["last_save_failed_at"]
            );
        }
        if stall {
            assert!(before.elapsed() >= Duration::from_secs(3));
        }
        assert!(app.expiry_dirty.load(std::sync::atomic::Ordering::SeqCst));
        if action_name == "stop" {
            assert_eq!(
                raw.printer("demo").await.unwrap().state,
                crate::backend::PrinterState::Idle
            );
        } else {
            assert_eq!(
                raw.job(&id).await.unwrap().state,
                crate::backend::JobState::Cancelled
            );
        }
        drop(lock);
        if !stall {
            std::fs::rename(&root, dir.path().join("blocker")).unwrap();
            std::fs::create_dir(&root).unwrap();
        }
        assert_eq!(
            crate::safety::state_write_count(&root.join("saved.json")),
            0
        );
        spawn_expiry(&app);
        tokio::task::yield_now().await;
        for tick in 1..=3 {
            tokio::time::advance(Duration::from_secs(300)).await;
            // Await the timer's filesystem work using an independent runtime
            // deadline: filesystem worker completion does not follow virtual time.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            loop {
                tokio::task::yield_now().await;
                if !app.expiry_dirty.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timer did not save on tick {tick}"
                );
            }
            assert_eq!(
                crate::safety::state_write_count(&root.join("saved.json")),
                1
            );
        }
        let saved: HashMap<String, Saved> =
            serde_json::from_slice(&std::fs::read(root.join("saved.json")).unwrap()).unwrap();
        assert!(saved.contains_key(&id));
        if action_name == "cancel" {
            let restored = crate::simulated::coverage_tests::backend();
            restored
                .restore_jobs(&root.join("jobs.json"))
                .await
                .unwrap();
            assert_eq!(
                restored.job(&id).await.unwrap().state,
                crate::backend::JobState::Cancelled
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stop_failed_save_is_retried_once_by_timer() {
        action_save_retry("stop", false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn stop_timed_out_save_is_retried_once_by_timer() {
        action_save_retry("stop", true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_failed_save_is_retried_once_by_timer() {
        action_save_retry("cancel", false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn idle_hour_does_not_write_state() {
        use tower::ServiceExt as _;
        let dir = tempfile::tempdir().unwrap();
        let router = router(
            Arc::new(crate::backend::coverage_tests::Bare),
            ServerConfig {
                storage: StorageConfig {
                    data_dir: dir.path().to_owned(),
                    min_free: 0,
                    ..StorageConfig::default()
                },
                ..ServerConfig::default()
            },
        );
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/printers")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        for _ in 0..720 {
            tokio::time::advance(Duration::from_secs(5)).await;
            tokio::task::yield_now().await;
        }
        for name in [
            "jobs.json",
            "saved.json",
            "queue.json",
            "safety.json",
            "confirmations.json",
            "history.jsonl",
            "history-pending.json",
        ] {
            assert_eq!(
                crate::safety::state_write_count(&dir.path().join(name)),
                0,
                "{name}"
            );
        }
    }

    #[test]
    fn invalid_job_text_is_rejected_without_insertion() {
        for (value, message) in [
            (
                "x".repeat(257),
                "Job fields are limited to 256 bytes of plain text.",
            ),
            (" \t".into(), "Use nonempty plain text job fields."),
            ("part\nname".into(), "Use nonempty plain text job fields."),
        ] {
            let mut fields = HashMap::new();
            assert_eq!(
                job_field(&mut fields, "name".into(), value),
                Err(bad(message))
            );
            assert!(fields.is_empty());
        }
    }
    #[tokio::test]
    async fn expiry_defers_while_queue_or_expiry_is_locked() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        app.saved.lock().await.insert(
            "a".repeat(32),
            Saved {
                options: Options::default(),
                created: Duration::ZERO,
                preview: None,
                files: None,
            },
        );
        let guard = app.expiring.lock().await;
        expire(&app).await.unwrap();
        drop(guard);
        let guard = app.queue.lock().await;
        expire(&app).await.unwrap();
        drop(guard);
        assert_eq!(app.saved.lock().await.len(), 1);
    }
    #[tokio::test]
    async fn upload_refuses_saved_job_capacity_before_reading_body() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        for n in 0..5000 {
            app.saved.lock().await.insert(
                format!("{n:032x}"),
                Saved {
                    options: Options::default(),
                    created: Duration::ZERO,
                    preview: None,
                    files: None,
                },
            );
        }
        let result = create(State(app), Request::new(axum::body::Body::empty())).await;
        assert_eq!(
            result.err().unwrap(),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many saved jobs. Wait for jobs to expire.".into()
            )
        );
    }
    #[tokio::test]
    async fn malformed_multipart_uploads_return_specific_errors() {
        let cases = [
            ("multipart/form-data", String::new(), "Cannot read the multipart upload."),
            ("multipart/form-data; boundary=test", "broken".into(), "Cannot read the multipart upload."),
            ("multipart/form-data; boundary=test", "--test\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\npart\r\n--test--\r\n".into(), "Choose one .3mf file."),
            ("multipart/form-data; boundary=test", format!("--test\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{}\r\n--test--\r\n", "x".repeat(257)), "Job fields are limited to 256 bytes of plain text."),
            ("multipart/form-data; boundary=test", "--test\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nPart\r\n--test--\r\n".into(), "Choose one .3mf file."),
        ];
        for (content_type, body, message) in cases {
            let dir = tempfile::tempdir().unwrap();
            let app = app(dir.path());
            let request = Request::builder()
                .header(header::CONTENT_TYPE, content_type)
                .body(axum::body::Body::from(body))
                .unwrap();
            assert_eq!(
                create_in(
                    &app,
                    &"a".repeat(32),
                    dir.path(),
                    request,
                    &kept(&app, &dir)
                )
                .await
                .unwrap_err(),
                bad(message)
            );
            assert!(app.saved.lock().await.is_empty());
        }
    }
}

#[cfg(test)]
#[path = "server_refusals.rs"]
mod refusal_tests;

#[cfg(test)]
mod damaged_saved_tests {
    use super::*;
    #[test]
    fn damaged_saved_options_fail_closed() {
        for bytes in [b"".as_slice(), b"{", b"{\"one\":false}"] {
            assert!(serde_json::from_slice::<HashMap<String, Saved>>(bytes).is_err());
        }
        let valid = serde_json::json!({"one":{"created":{"secs":0,"nanos":0}}});
        assert!(serde_json::from_value::<HashMap<String, Saved>>(valid.clone()).is_ok());
        for wrong_type in [false, true] {
            let mut value = valid.clone();
            if wrong_type {
                value["one"]["created"] = serde_json::json!(false);
            } else {
                value["one"]["future"] = serde_json::json!(true);
            }
            assert_eq!(
                serde_json::from_value::<HashMap<String, Saved>>(value).is_err(),
                wrong_type
            );
        }
    }
}

#[cfg(test)]
mod damaged_service_state_tests {
    use super::*;
    use tower::ServiceExt as _;

    fn service(root: &std::path::Path) -> Router {
        let config = toml::from_str(
            "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Demo'\n",
        )
        .unwrap();
        let backend = crate::simulated::Simulated::new(
            config,
            Arc::new(crate::simulated::SystemClock::default()),
        )
        .unwrap();
        router(
            Arc::new(backend),
            ServerConfig {
                storage: StorageConfig {
                    data_dir: root.to_owned(),
                    min_free: 0,
                    ..StorageConfig::default()
                },
                ..ServerConfig::default()
            },
        )
    }

    async fn printers(root: &std::path::Path) -> (StatusCode, String) {
        read(root, "/api/v1/printers").await
    }

    async fn read(root: &std::path::Path, uri: &str) -> (StatusCode, String) {
        let request = Request::builder()
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = service(root).oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn damaged_service_snapshots_fail_closed_without_replacing_files() {
        for name in ["jobs.json", "saved.json", "queue.json", "safety.json"] {
            for bytes in [b"".as_slice(), b"{", b"false"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join(name);
                std::fs::write(&path, bytes).unwrap();
                let (status, message) = read(dir.path(), "/api/v1/queue").await;
                assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{name}");
                assert!(
                    message.contains("Check") || message.contains("Remove"),
                    "{name}: {message}"
                );
                // The printer list still answers, names the problem and offers only Stop.
                let (status, list) = printers(dir.path()).await;
                assert_eq!(status, StatusCode::OK, "{name}: {list}");
                let list: serde_json::Value = serde_json::from_str(&list).unwrap();
                let detail = list[0]["detail"].as_str().unwrap();
                assert!(detail.ends_with("Until then only Stop works."), "{detail}");
                let controls = list[0]["controls"].as_array();
                assert!(controls.is_none_or(|all| all.iter().all(|one| one == "stop")));
                assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            let (status, _) = read(dir.path(), "/api/v1/queue").await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{name}");
            assert!(path.is_dir());
        }
    }

    #[tokio::test]
    async fn damaged_pending_history_never_blocks_the_service() {
        for bytes in [b"".as_slice(), b"{", b"false"] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("history-pending.json"), bytes).unwrap();
            let (status, message) = printers(dir.path()).await;
            assert_eq!(status, StatusCode::OK, "{message}");
            let copy = dir.path().join("history-pending.damaged.json");
            assert_eq!(std::fs::read(copy).unwrap(), bytes);
        }
    }
}

/// Exercise the production backend mapping, HTTP normalization and CLI builders.
#[doc(hidden)]
pub async fn fuzz_error_reply(kind: u8, message: String) -> Result<Vec<Vec<u8>>, String> {
    use crate::error_reply::CliError;
    let error = || match kind % 8 {
        0 => Error::NotFound,
        1 => Error::Busy,
        2 => Error::Refused(message.clone()),
        3 => Error::NotSent(message.clone()),
        4 => Error::Unavailable,
        5 => Error::NotSaved,
        6 => Error::Authentication,
        _ => Error::Failed(message.clone()),
    };
    let cli = CliError::from(error());
    let response = normalize_error(backend_error(error()).into_response()).await;
    let bytes = axum::body::to_bytes(response.into_body(), crate::error_reply::MAX_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let cli_value = cli.document();
    let queue = CliError::from_queue(&cli_value).document();
    Ok(vec![
        bytes.to_vec(),
        serde_json::to_vec(&cli_value).map_err(|e| e.to_string())?,
        serde_json::to_vec(&queue).map_err(|e| e.to_string())?,
    ])
}

#[tokio::test]
async fn error_reply_bounds_and_delivery_markers() {
    for kind in 0..8 {
        for message in [
            String::new(),
            "\0\n\"\\".repeat(65536),
            "é🦀".repeat(65536),
            String::from_utf8_lossy(&[0xff, 0xc0, 0x80]).repeat(65536),
        ] {
            for bytes in fuzz_error_reply(kind, message).await.unwrap() {
                assert!(bytes.len() <= crate::error_reply::MAX_BYTES);
                let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert!(value.get("error").unwrap().is_string());
                assert_eq!(
                    value.get("sent"),
                    (kind == 3).then_some(&serde_json::Value::Bool(false))
                );
            }
        }
    }
}
