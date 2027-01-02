//! Opening the desktop app never performs a machine action.
mod browser;
mod demo_jobs;
pub(crate) mod files;
pub(crate) mod printer_form;
#[cfg(test)]
mod tests;
pub(crate) mod update;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub use files::data_dir;

/// Present only for a service started by Open. Never installed by `serve`.
pub struct Session {
    pub(crate) quit: tokio::sync::watch::Sender<bool>,
    pub(crate) active: AtomicUsize,
    pub(crate) demo_config: Option<PathBuf>,
    pub(crate) printer_form: Option<Arc<printer_form::Form>>,
    /// Tells openers whose service this is. It is no secret and gives no access.
    pub(crate) id: String,
    pub(crate) updates: update::Updates,
    checking: std::sync::Mutex<Option<update::Task>>,
    /// Held while a demo print starts, so a double click starts one.
    pub(crate) demo_print: tokio::sync::Mutex<()>,
}
impl Session {
    fn new(
        demo_config: Option<PathBuf>,
        id: String,
    ) -> (Arc<Self>, tokio::sync::watch::Receiver<bool>) {
        let (quit, receiver) = tokio::sync::watch::channel(false);
        (
            Arc::new(Self {
                quit,
                active: AtomicUsize::new(0),
                demo_config,
                printer_form: None,
                id,
                updates: Default::default(),
                checking: Default::default(),
                demo_print: Default::default(),
            }),
            receiver,
        )
    }
    pub(crate) fn busy(&self) -> bool {
        self.active.load(Ordering::SeqCst) != 0
    }
    pub(crate) fn enter(self: &Arc<Self>) -> Active {
        self.active.fetch_add(1, Ordering::SeqCst);
        Active(self.clone())
    }
    fn swap_check(&self, task: Option<update::Task>) -> Option<update::Task> {
        let mut checking = self
            .checking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *checking, task)
    }
    /// Switches the update check. The old one can report nothing after this.
    pub(crate) async fn check_updates(&self, data: PathBuf, enabled: bool) {
        if let Some(old) = self.swap_check(None) {
            old.stop().await;
        }
        self.swap_check(update::start(self.updates.clone(), data, enabled));
    }
}
/// Counts requests without taking a lock that could delay Stop or Cancel.
pub(crate) struct Active(Arc<Session>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

pub const FIRST_PORT: u16 = 8730;
fn ports(first: u16) -> std::ops::RangeInclusive<u16> {
    first..=first.saturating_add(9)
}

fn resolve(data: Option<PathBuf>) -> Result<PathBuf, String> {
    let path = data.map_or_else(data_dir, Ok)?;
    std::path::absolute(path)
        .map_err(|_| "Cannot resolve the data folder. Choose --data-dir FOLDER.".to_owned())
}

/// What the command line and the icon program can choose.
pub struct Options {
    pub config: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub first_port: u16,
    /// Show the page. Off for the service process that `launch` starts.
    pub show: bool,
}

/// Shared by the command line and the icon program. The first opener owns the service until
/// orderly quit; later openers only show its page. All connections here are IPv4 loopback.
pub async fn open(options: Options) -> Result<(), String> {
    let data = resolve(options.data.clone());
    let result = match &data {
        Ok(data) => run(&options, data.clone()).await,
        Err(message) => Err(message.clone()),
    };
    if let Err(message) = &result {
        show_error(data.as_deref().ok(), message).await;
    }
    crate::log_file::finish();
    result
}

/// Opens the page from a program that must not stay running. macOS brings a running app
/// forward instead of starting it again, so an icon program that stays could never show the
/// page a second time. The service gets its own process, `program --service`.
pub async fn launch(program: &std::path::Path, options: Options) -> Result<(), String> {
    let data = resolve(options.data.clone());
    let result = match &data {
        Ok(data) => launch_service(program, &options, data).await,
        Err(message) => Err(message.clone()),
    };
    match result {
        Ok(Some(address)) => {
            show(address).await;
            Ok(())
        }
        // The service process has already shown its own error.
        Ok(None) => Err("Dutchman Print could not start. Read the page it opened.".into()),
        Err(message) => {
            show_error(data.as_deref().ok(), &message).await;
            Err(message)
        }
    }
}

async fn launch_service(
    program: &std::path::Path,
    options: &Options,
    data: &std::path::Path,
) -> Result<Option<SocketAddr>, String> {
    let mut command = std::process::Command::new(program);
    command.arg("--service").arg("--data-dir").arg(data);
    command
        .arg("--first-port")
        .arg(options.first_port.to_string());
    if let Some(config) = &options.config {
        command.arg("--config").arg(config);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Its own group: the system ends an app's remaining processes together with the app.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|_| {
        format!(
            "Cannot start {}. Install Dutchman Print again.",
            program.display()
        )
    })?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        // A service that finds one already running ends well at once, so look after it too.
        let ended = child.try_wait().ok().flatten();
        if ended.is_some_and(|status| !status.success()) {
            return Ok(None);
        }
        if ended.is_some() || files::app_id(data).is_some() {
            if let Some((address, version)) = own_service(data, options.first_port).await {
                // An older version is about to be replaced by the process started above.
                if ended.is_some() || version.is_none_or(|v| v == env!("CARGO_PKG_VERSION")) {
                    return Ok(Some(address));
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Dutchman Print did not start within a minute. Open it again; app.log in its data folder says more.".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The service an opener may show: its own app's, or a `serve` (which has no version here).
async fn own_service(data: &std::path::Path, first: u16) -> Option<(SocketAddr, Option<String>)> {
    let own = files::app_id(data);
    for (address, found) in look_at_all(first).await {
        match found {
            Some(Found::Serve) => return Some((address, None)),
            Some(Found::App { id, version }) if Some(&id) == own.as_ref() => {
                return Some((address, Some(version)))
            }
            // Another person's app, or one with another data folder.
            _ => {}
        }
    }
    None
}

async fn show_error(data: Option<&std::path::Path>, message: &str) {
    crate::log_file::say(message);
    let page = data
        .and_then(|data| files::error_page(data, message).ok())
        .or_else(|| {
            let id = crate::new_job_id().ok()?;
            let fallback = std::env::temp_dir().join(format!("dutchman-print-errors-{id}"));
            files::error_page(&fallback, message).ok()
        });
    if let Some(page) = page {
        if let Err(problem) = browser::open(&browser::file_url(&page)).await {
            crate::log_file::say(&problem);
        }
    }
}

async fn startup_lock(data: &std::path::Path) -> Result<std::fs::File, String> {
    for _ in 0..100 {
        if let Ok(lock) = files::lock(&data.join("open.lock")) {
            return Ok(lock);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("Cannot lock {}. Another open may still be starting. Wait a moment and open Dutchman Print again; check this folder's permissions if it keeps failing.", data.display()))
}

struct Opened {
    address: SocketAddr,
    server: Option<tokio::task::JoinHandle<Result<(), std::io::Error>>>,
    form: Option<Arc<printer_form::Form>>,
}

async fn run(options: &Options, data: PathBuf) -> Result<(), String> {
    let mut form: Option<Arc<printer_form::Form>> = None;
    let mut show_page = options.show;
    let mut service_port = options.first_port;
    loop {
        let opened = match start_with(
            options.config.clone(),
            data.clone(),
            service_port,
            form.clone(),
        )
        .await
        {
            Ok(opened) => opened,
            Err(error) => {
                let Some(saved) = &form else {
                    return Err(error);
                };
                saved.recover(&error).await?;
                start_with(
                    options.config.clone(),
                    data.clone(),
                    service_port,
                    form.clone(),
                )
                .await?
            }
        };
        service_port = opened.address.port();
        if show_page {
            show(opened.address).await;
            show_page = false;
        }
        let Some(server) = opened.server else {
            break;
        };
        if let Some(saved) = &opened.form {
            saved.started().await;
        }
        server
            .await
            .map_err(|_| "Dutchman Print stopped unexpectedly. Open it again and check app.log.")?
            .map_err(|_| "Dutchman Print stopped unexpectedly. Open it again and check app.log.")?;
        form = opened.form;
        if !form
            .as_ref()
            .is_some_and(|saved| saved.restart.swap(false, Ordering::SeqCst))
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
async fn start(
    config_path: Option<PathBuf>,
    data: PathBuf,
    first_port: u16,
) -> Result<Opened, String> {
    start_with(config_path, data, first_port, None).await
}

async fn start_with(
    config_path: Option<PathBuf>,
    data: PathBuf,
    first_port: u16,
    saved_form: Option<Arc<printer_form::Form>>,
) -> Result<Opened, String> {
    files::private_dir(&data)?;
    let startup = startup_lock(&data).await?;
    // Scan the fixed range, rather than trusting a saved address or a damaged hint file.
    // The listening socket itself remembers the address and arbitrates simultaneous opens.
    let id = files::make_app_id(&data)?;
    if let Some((address, version)) = own_service(&data, first_port).await {
        // After an update the old program may still be running. Replace it, unless an action
        // is still going out: then its page is the right one to show.
        let old = version.is_some_and(|version| version != env!("CARGO_PKG_VERSION"));
        if !old || quit_at(address, Duration::from_secs(20)).await == Quit::Busy {
            drop(startup);
            return Ok(Opened {
                address,
                server: None,
                form: None,
            });
        }
    }
    let create = config_path.is_none();
    let path = config_path
        .map(Ok)
        .unwrap_or_else(crate::config::default_path)?;
    let path = std::path::absolute(path)
        .map_err(|_| "Cannot resolve the config file. Set --config FILE.")?;
    let config = files::config(&path, create);
    // A process has one log. Unit tests open several apps in theirs; tests/app_open.rs covers it.
    if !cfg!(test) {
        crate::log_file::start(&data.join("app.log"), &data, &path, config.as_ref().ok())?;
    }
    crate::log_file::say(&format!("Dutchman Print data: {}", data.display()));
    let config = config?;
    // Share the service lock with `serve`. Never run two owners over the same saved jobs.
    // An app that was just asked to quit may need a moment more to finish its last saves.
    let mut held = files::lock(&data.join("serve.lock"));
    for _ in 0..100 {
        if held.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        held = files::lock(&data.join("serve.lock"));
    }
    let service_lock = held.map_err(|_| format!("Another service is using {}. Open its address in your browser, or quit it before opening Dutchman Print again.", data.display()))?;
    let mut bound = None;
    for port in ports(first_port) {
        if saved_form.is_some() && port != first_port {
            break;
        }
        if let Ok(listener) = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            bound = Some(listener);
            break;
        }
    }
    let listener = bound.ok_or_else(|| format!("Cannot open Dutchman Print: ports {first_port} through {} on 127.0.0.1 are in use. Close another local service, then open Dutchman Print again.", first_port.saturating_add(9)))?;
    let address = listener
        .local_addr()
        .map_err(|_| "Cannot read the local listening address. Open Dutchman Print again.")?;
    let demo =
        (config.backend.kind == "simulated" && config.printers.len() == 1).then_some(path.clone());
    let check_for_updates = config.server.app.check_for_updates;
    let slicer_upload = crate::slicer_upload::Keys::new(&config);
    let notify = crate::notify::Settings::from_config(&config);
    let real = config.backend.kind == "printers";
    let backend: Arc<dyn crate::backend::Backend> = if real {
        Arc::new(crate::printers::Printers::new(config).map_err(|_| setup_error(&path))?)
    } else {
        Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .map_err(|_| setup_error(&path))?,
        )
    };
    // Also after a quit instead of a restart, so it goes by the files and not by the form.
    let aside = if real {
        demo_jobs::set_aside(&data)?
    } else {
        demo_jobs::set_real_aside(&data)?
    };
    if saved_form.is_some() {
        // Fail before publishing a new listener if the backend cannot restore the saved jobs.
        // Restoration reconciles state; it never repeats an uncertain start.
        let restored = tokio::time::timeout(
            Duration::from_secs(30),
            backend.restore_jobs(&data.join("jobs.json")),
        )
        .await;
        if !matches!(restored, Ok(Ok(()))) {
            if let Some(aside) = aside {
                aside.put_back()?;
            }
            return Err("Cannot restore saved jobs with the saved printer settings.".into());
        }
    }
    let form = match saved_form {
        Some(form) => form,
        None => printer_form::Form::new(path.clone())?,
    };
    let (mut session, mut quit) = Session::new(demo, id);
    if let Some(session) = Arc::get_mut(&mut session) {
        session.printer_form = Some(form.clone());
    }
    let mut settings = crate::ServerConfig {
        app: Some(session.clone()),
        slicer_upload,
        notify,
        ..Default::default()
    };
    settings.storage.data_dir = data.clone();
    let (router, safety) = crate::router_with_shutdown(backend, settings);
    // Spawn before releasing the startup lock: a second opener sees a working health route.
    let server = tokio::spawn(async move {
        let _owner = service_lock;
        session.check_updates(data, check_for_updates).await;
        let served = crate::service::serve_until(listener, router, safety.as_ref(), async move {
            tokio::select! {
                _ = quit.changed() => {},
                _ = signal() => {},
            }
        })
        .await;
        session.swap_check(None);
        served
    });
    drop(startup);
    Ok(Opened {
        address,
        server: Some(server),
        form: Some(form),
    })
}

fn setup_error(path: &std::path::Path) -> String {
    format!("Cannot set up the printers in {}. Run dutchman-print config-check with this config, fix the reported settings, then open Print again.", path.display())
}

async fn show(address: SocketAddr) {
    let url = format!("http://{address}/farm");
    crate::log_file::say(&format!("Dutchman Print: {url}"));
    if let Err(message) = browser::open(&url).await {
        crate::log_file::say(&message);
    }
}

async fn signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async { match &mut terminate {
                Some(signal) => { signal.recv().await; },
                None => std::future::pending::<()>().await,
            } } => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Which Print answers on a port.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// A `serve` the person started. It has no app id, so any opener may show it.
    Serve,
    /// An app service, with the id kept in its private data folder.
    App { id: String, version: String },
}

/// One bounded loopback request. Any reply that is not plain HTTP counts as no answer.
async fn ask(address: SocketAddr, request: &str, wait: Duration) -> Option<(u16, String)> {
    let asked = async {
        let mut socket = tokio::net::TcpStream::connect(address).await.ok()?;
        socket.write_all(request.as_bytes()).await.ok()?;
        let mut reply = Vec::new();
        socket.take(8193).read_to_end(&mut reply).await.ok()?;
        if reply.len() > 8192 {
            return None;
        }
        let reply = std::str::from_utf8(&reply).ok()?;
        let (headers, body) = reply.split_once("\r\n\r\n")?;
        let status = headers.lines().next()?.strip_prefix("HTTP/1.1 ")?;
        Some((status.get(..3)?.parse().ok()?, body.to_owned()))
    };
    tokio::time::timeout(wait, asked).await.ok().flatten()
}

async fn look(address: SocketAddr) -> Option<Found> {
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    let (status, body) = ask(address, &request, Duration::from_millis(500)).await?;
    if status != 200 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    if value.get("service")?.as_str()? != "dutchman-print" || value.get("api")?.as_u64()? != 1 {
        return None;
    }
    let text = |name: &str| value.get(name).and_then(|value| value.as_str());
    Some(match text("app") {
        Some(id) => Found::App {
            id: id.to_owned(),
            version: text("version").unwrap_or_default().to_owned(),
        },
        None => Found::Serve,
    })
}

/// Looks at every port at the same time and answers in port order. Windows takes its time to
/// refuse a closed port, so one after the other would cost seconds at every start.
async fn look_at_all(first: u16) -> Vec<(SocketAddr, Option<Found>)> {
    futures_util::future::join_all(ports(first).map(|port| async move {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        (address, look(address).await)
    }))
    .await
}

/// How asking the app's own service to quit ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quit {
    /// It has quit, or none was running.
    Done,
    /// It is still running, for example because an action is still going out.
    Busy,
}

/// Quits the app service that uses this data folder, as its Quit button does. It never touches
/// a `serve`, another person's app or a printer.
pub async fn quit(data: Option<PathBuf>, first_port: u16) -> Result<Quit, String> {
    let data = resolve(data)?;
    let Some(id) = files::app_id(&data) else {
        return Ok(Quit::Done);
    };
    for (address, found) in look_at_all(first_port).await {
        if matches!(found, Some(Found::App { id: found, .. }) if found == id) {
            return Ok(quit_at(address, Duration::from_secs(30)).await);
        }
    }
    Ok(Quit::Done)
}

async fn quit_at(address: SocketAddr, wait: Duration) -> Quit {
    let request = format!("POST /app/quit HTTP/1.1\r\nHost: {address}\r\nX-Dutchman-Print-App: quit\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        // Asked again only while it answers "busy": quitting twice changes nothing more.
        let _ = ask(address, &request, Duration::from_secs(5)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        if tokio::net::TcpStream::connect(address).await.is_err() {
            return Quit::Done;
        }
    }
    Quit::Busy
}
