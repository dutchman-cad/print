//! PrusaLink transport, written from Prusa's public protocol documentation.

use crate::backend::{Error, JobState, Printer, PrinterState};
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper_util::rt::TokioIo;
use md5::{Digest as _, Md5};
use serde_json::Value;
use std::time::Duration;

trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

const STATUS_TIMEOUT: Duration = Duration::from_secs(4);
pub struct Client {
    config: crate::config::Printer,
    uri: Uri,
    tls: std::sync::Arc<rustls::ClientConfig>,
    connection: tokio::sync::Mutex<Option<Connection>>,
    closed: std::sync::atomic::AtomicBool,
    authentication: tokio::sync::Mutex<Option<(String, u32)>>,
    terminal: std::sync::Mutex<std::collections::VecDeque<(String, String, JobState)>>,
}
struct Connection {
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    driver: tokio::task::JoinHandle<()>,
    progress: tokio::sync::watch::Sender<crate::progress::Progress>,
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.driver.abort();
    }
}
pub struct Snapshot {
    pub printer: Printer,
    pub status: Value,
    pub job: Option<Value>,
}
fn not_sent(message: &str) -> Error {
    Error::NotSent(message.into())
}
fn refused(message: &str) -> Error {
    Error::Refused(message.into())
}

pub fn validate(config: &crate::config::Printer) -> Result<(), String> {
    crate::proxy::validate_prusalink(config)?;
    let uri: Uri = config
        .url
        .as_deref()
        .unwrap_or_default()
        .parse()
        .map_err(|_| "Set a printer URL as http://host[:port] or https://host[:port].")?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.host().is_none()
        || uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || !matches!(uri.path_and_query().map(|p| p.as_str()), None | Some("/"))
    {
        return Err(
            "Set a printer URL as http://host[:port] or https://host[:port], without credentials or a path.".into(),
        );
    }
    if let Some(authority) = uri.authority() {
        let suffix = authority
            .as_str()
            .strip_prefix(authority.host())
            .unwrap_or_default();
        if !suffix.is_empty()
            && suffix
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .is_none_or(|p| p == 0)
        {
            return Err("Set a printer port between 1 and 65535.".into());
        }
    }
    let credentials = match (&config.api_key, &config.username, &config.password) {
        (Some(key), None, None) => !key.is_empty(),
        (None, Some(user), Some(password)) => !user.is_empty() && !password.is_empty(),
        _ => false,
    };
    if !credentials {
        return Err("Set either api_key or username and password for each printer.".into());
    }
    for value in [&config.api_key, &config.username, &config.password]
        .into_iter()
        .flatten()
    {
        if value.chars().any(char::is_control) || value.len() > 1024 {
            return Err("Use credentials of at most 1024 bytes without control characters.".into());
        }
    }
    if config
        .nozzle_diameter
        .is_some_and(|d| !d.is_finite() || d <= 0.0 || d > 10.0)
    {
        return Err("Set nozzle_diameter in millimetres, greater than 0 and at most 10.".into());
    }
    if config.storage.as_deref().is_some_and(|s| !storage_name(s)) {
        return Err("Set storage to a single storage path name, such as local or usb.".into());
    }
    Ok(())
}
fn storage_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn read_only(method: &Method, upload: bool) -> bool {
    method == Method::GET && !upload
}
impl Client {
    /// There is no protocol logout; release the cached HTTP socket without another request.
    pub async fn shutdown(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(mut connection) = self.connection.lock().await.take() {
            connection.driver.abort();
            let _ = (&mut connection.driver).await;
        }
    }

    pub fn new(config: crate::config::Printer) -> Result<Self, String> {
        validate(&config)?;
        let uri: Uri = config
            .url
            .as_deref()
            .unwrap_or_default()
            .parse()
            .map_err(|_| "Check printer URL.")?;
        let mut roots = rustls::RootCertStore::empty();
        if uri.scheme_str() == Some("https") {
            for cert in rustls_native_certs::load_native_certs().certs {
                roots
                    .add(cert)
                    .map_err(|_| "Cannot load system certificate trust.")?;
            }
            if roots.is_empty() {
                return Err("No system certificate trust is available for HTTPS.".into());
            }
        }
        let tls = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
            .with_safe_default_protocol_versions()
            .map_err(|_| "Cannot configure HTTPS.")?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config,
            uri,
            tls: std::sync::Arc::new(tls),
            connection: tokio::sync::Mutex::new(None),
            closed: std::sync::atomic::AtomicBool::new(false),
            authentication: tokio::sync::Mutex::new(None),
            terminal: std::sync::Mutex::new(std::collections::VecDeque::new()),
        })
    }
    async fn raw(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
        auth: Option<String>,
        upload: bool,
        deadline: Duration,
    ) -> Result<(StatusCode, HeaderMap, Bytes), Error> {
        let read = read_only(&method, upload);
        let (result, stale) = self
            .raw_once(
                method.clone(),
                path,
                body.clone(),
                auth.clone(),
                upload,
                deadline,
            )
            .await;
        if stale && read {
            // The printer closed the idle keep-alive socket before this request reached it.
            // A read is safe to repeat once on a fresh connection; controls are never repeated.
            return self
                .raw_once(method, path, body, auth, upload, deadline)
                .await
                .0;
        }
        result
    }
    /// Sends one request. The flag is true when a reused connection failed before any reply.
    async fn raw_once(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
        auth: Option<String>,
        upload: bool,
        deadline: Duration,
    ) -> (Result<(StatusCode, HeaderMap, Bytes), Error>, bool) {
        let stale = std::sync::atomic::AtomicBool::new(false);
        let mut cached = self.connection.lock().await;
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return (Err(Error::Unavailable), false);
        }
        let mut active = cached.take();
        drop(cached);
        // A command never rides an idle keep-alive socket: the printer may have closed it,
        // and a command is never repeated, so it would fail without reaching the printer.
        if active.as_ref().is_some_and(|c| c.sender.is_closed()) || !read_only(&method, upload) {
            active = None;
        }
        let (progress, _) = crate::progress::channel();
        let progress = active
            .as_ref()
            .map(|c| c.progress.clone())
            .unwrap_or(progress);
        crate::progress::touch(&progress);
        let updates = progress.subscribe();
        let size = body.len() as u64;
        let preflight_error = |message: &str| {
            if read_only(&method, upload) {
                Error::Refused(message.into())
            } else {
                not_sent(message)
            }
        };
        let operation = async {
            if active.as_ref().is_some_and(|c| c.sender.is_closed()) {
                active = None;
            }
            let reused = active.is_some();
            if active.is_none() {
                let host = crate::http_host(&self.uri).ok_or(Error::Unavailable)?;
                let https = self.uri.scheme_str() == Some("https");
                let socket = crate::proxy::connect(&self.config, &self.uri)
                    .await
                    .map_err(|error| {
                        crate::printers::control_connect(
                            if method != Method::GET {
                                crate::printers::before_send(error)
                            } else {
                                error
                            },
                            !upload
                                && ((method != Method::GET && path.starts_with("/api/v1/job/"))
                                    || (method == Method::POST
                                        && path.starts_with("/api/v1/files/"))),
                        )
                    })?;
                let stream: Box<dyn Stream> = if https {
                    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
                        .map_err(|_| preflight_error("Check the HTTPS hostname."))?;
                    Box::new(tokio_rustls::TlsConnector::from(self.tls.clone())
                        .connect(name, socket).await
                        .map_err(|error| { crate::status_detail::certificate(&error); preflight_error("Cannot verify the PrusaLink HTTPS connection. Check the certificate trust and hostname.") })?)
                } else {
                    Box::new(socket)
                };
                let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(
                    crate::progress::Stream::new(stream, progress.clone()),
                ))
                .await
                .map_err(|_| Error::Unavailable)?;
                let task = tokio::spawn(async move {
                    let _ = connection.await;
                });
                active = Some(Connection {
                    sender,
                    driver: task,
                    progress,
                });
            }
            let connection = active.as_mut().ok_or(Error::Unavailable)?;
            crate::progress::touch(&connection.progress);
            let mut request = Request::builder()
                .method(method.clone())
                .uri(path)
                .header(
                    "Host",
                    self.uri.authority().ok_or(Error::Unavailable)?.as_str(),
                )
                .header("Accept", "application/json")
                .header("Content-Length", body.len());
            if let Some(key) = &self.config.api_key {
                request = request.header("X-Api-Key", key);
            }
            if let Some(auth) = auth {
                request = request.header("Authorization", auth);
            }
            if upload {
                request = request
                    .header("Content-Type", "application/octet-stream")
                    .header("Print-After-Upload", "?0")
                    .header("Overwrite", "?0");
            }
            let request = request
                .body(Full::new(body))
                .map_err(|_| preflight_error("Check printer credentials."))?;
            if matches!(*request.method(), Method::DELETE | Method::PUT)
                && request.uri().path().starts_with("/api/v1/job/")
            {
                crate::stop_deadline::sending()?;
            }
            let response = connection.sender.send_request(request).await.map_err(|_| {
                stale.store(reused, std::sync::atomic::Ordering::Relaxed);
                Error::Unavailable
            })?;
            let (parts, body) = response.into_parts();
            let bytes = Limited::new(body, 1 << 20)
                .collect()
                .await
                .map_err(|_| Error::Unavailable)?
                .to_bytes();
            Ok((parts.status, parts.headers, bytes))
        };
        let result = if upload {
            // Reused sockets retain their own progress channel.
            crate::progress::timeout(deadline, crate::progress::REPLY, updates, size, operation)
                .await
                .map_err(|_| Error::Unavailable)
        } else {
            tokio::time::timeout(deadline, operation)
                .await
                .map_err(|_| crate::status_detail::timed_out())
        };
        let result = match result {
            Ok(Ok(value)) => {
                let mut cached = self.connection.lock().await;
                if !self.closed.load(std::sync::atomic::Ordering::SeqCst) {
                    *cached = active;
                }
                Ok(value)
            }
            Ok(Err(error)) | Err(error) => Err(error),
        };
        (result, stale.into_inner())
    }
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
        upload: bool,
    ) -> Result<(StatusCode, Bytes), Error> {
        let deadline = if upload {
            Duration::from_secs(30)
        } else if method == Method::GET {
            STATUS_TIMEOUT
        } else {
            Duration::from_secs(15)
        };
        let credentials = self
            .config
            .username
            .as_ref()
            .zip(self.config.password.as_ref());
        if credentials.is_some() && self.authentication.lock().await.is_none() {
            let (code, headers, _) = self
                .raw(
                    Method::GET,
                    "/api/v1/status",
                    Bytes::new(),
                    None,
                    false,
                    STATUS_TIMEOUT,
                )
                .await?;
            if code != StatusCode::UNAUTHORIZED {
                return Err(Error::Authentication);
            }
            let challenge = headers
                .get("www-authenticate")
                .and_then(|v| v.to_str().ok())
                .ok_or(Error::Authentication)?;
            let mut cache = self.authentication.lock().await;
            if cache.is_none() {
                *cache = Some((challenge.to_owned(), 0));
            }
        }
        for attempt in 0..2 {
            let mut cache = self.authentication.lock().await;
            let auth = if let (Some((user, password)), Some((challenge, count))) =
                (credentials, cache.as_mut())
            {
                *count = count.checked_add(1).ok_or(Error::Authentication)?;
                Some(digest(
                    challenge,
                    user,
                    password,
                    method.as_str(),
                    path,
                    *count,
                )?)
            } else {
                None
            };
            drop(cache);
            let (code, headers, bytes) = self
                .raw(method.clone(), path, body.clone(), auth, upload, deadline)
                .await
                .map_err(|error| match error {
                    Error::NotSent(message) if attempt > 0 => Error::Refused(message),
                    other => other,
                })?;
            if code == StatusCode::UNAUTHORIZED {
                let challenge = headers
                    .get("www-authenticate")
                    .and_then(|v| v.to_str().ok());
                // A 401 with stale=true means the printer refused the request before acting on
                // it, so even a command is resent once with the fresh nonce. Every other
                // failure of a command is final.
                if attempt == 0
                    && credentials.is_some()
                    && challenge.is_some_and(|c| {
                        c.split(',')
                            .any(|f| f.trim() == "stale=true" || f.trim() == "stale=\"true\"")
                    })
                {
                    *self.authentication.lock().await = challenge.map(|c| (c.to_owned(), 0));
                    continue;
                }
                *self.authentication.lock().await = None;
                return Err(Error::Authentication);
            }
            if code == StatusCode::FORBIDDEN {
                return Err(Error::Authentication);
            }
            return Ok((code, bytes));
        }
        Err(Error::Authentication)
    }
    pub fn nozzle_diameter(&self) -> Option<f64> {
        self.config.nozzle_diameter
    }
    pub fn storage<'a>(&self, report: &'a Value, size: u64) -> Result<&'a str, Error> {
        let list = report
            .get("storage_list")
            .and_then(Value::as_array)
            .ok_or_else(|| refused("Printer storage is unavailable. Read storage again."))?;
        let mut choices = list.iter().filter(|entry| {
            entry.get("available").and_then(Value::as_bool) == Some(true)
                && entry.get("read_only").and_then(Value::as_bool) == Some(false)
                && self.config.storage.as_deref().is_none_or(|selected| {
                    entry
                        .get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|path| path.trim_matches('/') == selected)
                })
        });
        let entry = choices.next().ok_or_else(|| refused(
            "No available writable storage matches the configuration. Check printer storage and the storage setting."))?;
        if choices.next().is_some() {
            return Err(refused("Printer storage is ambiguous. Set storage to one available writable storage path name."));
        }
        let name = entry
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_matches('/');
        if !storage_name(name) {
            return Err(refused(
                "Printer storage path is not supported. Check printer storage.",
            ));
        }
        if entry
            .get("free_space")
            .and_then(Value::as_u64)
            .is_none_or(|free| free < size)
        {
            return Err(refused(
                "Storage has insufficient or unknown free space. Check printer storage.",
            ));
        }
        Ok(name)
    }
    pub async fn json(&self, path: &str) -> Result<Value, Error> {
        let (code, body) = self.request(Method::GET, path, Bytes::new(), false).await?;
        if code != StatusCode::OK {
            return Err(Error::Unavailable);
        }
        self.config
            .private_reply(crate::status_detail::json(&body)?)
    }
    pub(crate) fn terminal(&self, id: &str, name: &str) -> Option<JobState> {
        self.terminal
            .lock()
            .ok()?
            .iter()
            .find(|(seen_id, seen_name, _)| seen_id == id && seen_name == name)
            .map(|(_, _, state)| *state)
    }
    pub async fn snapshot(&self) -> Result<Snapshot, Error> {
        tokio::time::timeout(STATUS_TIMEOUT, self.snapshot_in())
            .await
            .map_err(|_| crate::status_detail::timed_out())?
    }
    async fn snapshot_in(&self) -> Result<Snapshot, Error> {
        let status = self.json("/api/v1/status").await?;
        let detail = status
            .pointer("/printer/state")
            .and_then(Value::as_str)
            .ok_or_else(|| { crate::status_detail::record("Reply is missing required printer telemetry. Check the configured printer kind and API URL."); Error::Unavailable })?;
        let state = parse_state(detail);
        let job = if status.get("job").is_some_and(|j| !j.is_null()) {
            let value = self.json("/api/v1/job").await?;
            if value.get("id") != status.pointer("/job/id") {
                return Err(refused(
                    "Printer job changed while reading status. Read status again.",
                ));
            }
            Some(value)
        } else {
            None
        };
        let printer = Printer {
            controls: crate::backend::ALL_CONTROLS
                .iter()
                .copied()
                .map(String::from)
                .collect(),
            id: self.config.id.clone(),
            name: self.config.name.clone(),
            model: self.config.model.clone(),
            state,
            detail: Some(detail.into()),
            needs_clearing: matches!(detail, "FINISHED" | "STOPPED" | "ERROR").then_some(true),
            needs_clearing_reason: None,
            camera: self.config.camera_url.is_some(),
            job_path: None,
            job_id: job
                .as_ref()
                .and_then(|j| j.get("id"))
                .and_then(Value::as_u64)
                .map(|id| id.to_string()),
            job_name: job
                .as_ref()
                .and_then(|j| {
                    j.pointer("/file/display_name")
                        .or_else(|| j.pointer("/file/name"))
                })
                .and_then(Value::as_str)
                .map(str::to_owned),
            progress: status
                .pointer("/job/progress")
                .and_then(Value::as_f64)
                .filter(|v| (0.0..=100.0).contains(v))
                .map(|v| v / 100.0),
            seconds_left: status
                .pointer("/job/time_remaining")
                .and_then(Value::as_u64),
            nozzle_temperature: status
                .pointer("/printer/temp_nozzle")
                .and_then(Value::as_f64),
            slots: Vec::new(),
            bed_temperature: status.pointer("/printer/temp_bed").and_then(Value::as_f64),
        };
        if let (Some(id), Some(name), Some(outcome)) = (
            &printer.job_id,
            printer.job_name.as_ref().filter(|name| name.len() <= 256),
            match detail {
                "FINISHED" => Some(JobState::Done),
                "STOPPED" => Some(JobState::Cancelled),
                _ => None,
            },
        ) {
            if let Ok(mut terminal) = self.terminal.lock() {
                if !terminal
                    .iter()
                    .any(|(seen, seen_name, _)| seen == id && seen_name == name)
                {
                    if terminal.len() >= 64 {
                        terminal.pop_front();
                    }
                    terminal.push_back((id.clone(), name.clone(), outcome));
                }
            }
        }
        Ok(Snapshot {
            printer,
            status,
            job,
        })
    }
    pub fn offline(&self, error: &Error) -> Printer {
        Printer {
            controls: crate::backend::ALL_CONTROLS
                .iter()
                .copied()
                .map(String::from)
                .collect(),
            id: self.config.id.clone(),
            name: self.config.name.clone(),
            model: self.config.model.clone(),
            state: PrinterState::Offline,
            detail: Some(
                match error {
                    Error::Authentication => "Authentication failed. Check printer credentials.",
                    Error::Refused(_) => "Telemetry could not be reconciled. Read fresh status.",
                    _ => "Fresh telemetry unavailable.",
                }
                .into(),
            ),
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
}
fn md5(text: &str) -> String {
    Md5::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}
fn digest(
    challenge: &str,
    user: &str,
    password: &str,
    method: &str,
    path: &str,
    count: u32,
) -> Result<String, Error> {
    let text = challenge
        .strip_prefix("Digest ")
        .ok_or_else(|| refused("Printer requires authentication. Check printer credentials."))?;
    let mut fields = std::collections::HashMap::new();
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        let key: String = chars.by_ref().take_while(|c| *c != '=').collect();
        let mut value = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '"' {
                    break;
                }
                if c == '\\' {
                    if let Some(c) = chars.next() {
                        value.push(c);
                    }
                } else {
                    value.push(c);
                }
            }
            while chars.peek().is_some_and(|c| *c == ',' || c.is_whitespace()) {
                chars.next();
            }
        } else {
            value = chars
                .by_ref()
                .take_while(|c| *c != ',')
                .collect::<String>()
                .trim()
                .into();
        }
        fields.insert(key.trim().to_ascii_lowercase(), value);
    }
    let realm = fields
        .get("realm")
        .ok_or_else(|| refused("Printer authentication details are missing. Check printer compatibility and read status again."))?;
    let nonce = fields
        .get("nonce")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            refused("Printer authentication challenge is missing. Read status again.")
        })?;
    let algorithm = fields.get("algorithm").map(String::as_str).unwrap_or("MD5");
    if !matches!(algorithm, "MD5" | "MD5-sess") {
        return Err(refused("Printer authentication algorithm is not supported yet. Choose a supported printer authentication method."));
    }
    let qop = fields.get("qop");
    if qop.is_some_and(|v| !v.split(',').any(|v| v.trim() == "auth")) {
        return Err(refused("Printer authentication protection is not supported yet. Choose a supported printer authentication method."));
    }
    let cnonce = crate::new_job_id().map_err(Error::Failed)?;
    let mut ha1 = md5(&format!("{user}:{realm}:{password}"));
    if algorithm == "MD5-sess" {
        ha1 = md5(&format!("{ha1}:{nonce}:{cnonce}"));
    }
    let ha2 = md5(&format!("{method}:{path}"));
    let nc = format!("{count:08x}");
    let response = if qop.is_some() {
        md5(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))
    } else {
        md5(&format!("{ha1}:{nonce}:{ha2}"))
    };
    let mut auth = format!("Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{response}\", algorithm={algorithm}", quoted(user), quoted(realm), quoted(nonce), quoted(path));
    if qop.is_some() {
        auth.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
    } else if algorithm == "MD5-sess" {
        auth.push_str(&format!(", cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = fields.get("opaque") {
        auth.push_str(&format!(", opaque=\"{}\"", quoted(opaque)));
    }
    Ok(auth)
}

fn parse_state(detail: &str) -> PrinterState {
    match detail {
        "IDLE" | "READY" | "FINISHED" | "STOPPED" => PrinterState::Idle,
        "PRINTING" => PrinterState::Printing,
        "BUSY" => PrinterState::Busy,
        "PAUSED" => PrinterState::Paused,
        "ATTENTION" => PrinterState::Attention,
        _ => PrinterState::Error,
    }
}

#[doc(hidden)]
pub fn fuzz_digest(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    // Input: challenge, then an optional newline and the password, so both are fuzzed.
    if let Ok(text) = std::str::from_utf8(data) {
        let (challenge, rest) = text.split_at(text.find('\n').unwrap_or(text.len()));
        let password = rest.strip_prefix('\n').unwrap_or(rest);
        let _ = digest(
            challenge,
            "synthetic-user",
            password,
            "GET",
            "/api/v1/status",
            1,
        );
    }
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = parse_state(text);
    }
}

#[cfg(test)]
#[path = "../tests/helpers/frozen_time.rs"]
mod frozen_time;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[tokio::test]
    async fn control_connect_failure_is_not_sent_but_reads_remain_unavailable() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = Client::new(crate::config::Printer {
            url: Some(format!("http://{address}")),
            api_key: Some("synthetic-key".into()),
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            loop {
                let mut line = String::new();
                assert!(socket.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            // Close the listener before replying so the follow-up cannot reconnect.
            drop(listener);
            socket
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            socket.get_mut().shutdown().await.unwrap();
        });
        assert!(client
            .request(Method::PUT, "/api/v1/job/1/pause", Bytes::new(), false)
            .await
            .is_ok());
        server.await.unwrap();
        client.connection.lock().await.take();
        assert!(matches!(
            client
                .request(
                    Method::POST,
                    "/api/v1/files/usb/synthetic.gcode",
                    Bytes::new(),
                    false
                )
                .await,
            Err(Error::NotSent(_))
        ));
        assert!(matches!(
            client
                .request(Method::GET, "/status", Bytes::new(), false)
                .await,
            Err(Error::Unavailable)
        ));
        assert!(matches!(
            client
                .request(Method::PUT, "/api/v1/job/1/pause", Bytes::new(), false)
                .await,
            Err(Error::NotSent(_))
        ));
        assert!(matches!(
            client
                .request(Method::GET, "/status", Bytes::new(), false)
                .await,
            Err(Error::Unavailable)
        ));
    }

    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    use crate::proxy::test_proxy;

    #[tokio::test]
    async fn control_write_and_failed_followup_never_claim_not_sent() {
        for tls_failure in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut client = Client::new(crate::config::Printer {
                url: Some(format!("http://{address}")),
                api_key: Some("synthetic-key".into()),
                ..Default::default()
            })
            .unwrap();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                assert!(head(&mut socket).await);
                if tls_failure {
                    socket
                        .get_mut()
                        .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                        .await
                        .unwrap();
                    let (mut tls, _) = listener.accept().await.unwrap();
                    let mut bytes = [0; 4096];
                    assert!(tls.read(&mut bytes).await.unwrap() > 0);
                    tls.shutdown().await.unwrap();
                } else {
                    socket
                        .get_mut()
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n{}")
                        .await
                        .unwrap();
                    socket.get_mut().shutdown().await.unwrap();
                }
            });
            let result = client
                .request(Method::PUT, "/api/v1/job/1/pause", Bytes::new(), false)
                .await;
            if tls_failure {
                assert!(result.is_ok());
                client.uri = format!("https://{address}").parse().unwrap();
                client.connection.lock().await.take();
                assert!(matches!(
                    client.json("/api/v1/status").await,
                    Err(Error::Refused(_))
                ));
            } else {
                assert!(matches!(result, Err(Error::Unavailable)));
            }
            tokio::time::timeout(Duration::from_secs(30), server)
                .await
                .unwrap()
                .unwrap();
            client.shutdown().await;
        }
    }

    #[test]
    fn explicit_ports_and_truncated_digest_escape() {
        let mut config = crate::config::Printer {
            url: Some("http://127.0.0.1:8080".into()),
            api_key: Some(format!("synthetic-{}", std::process::id())),
            ..Default::default()
        };
        assert_eq!(validate(&config), Ok(()));
        config.url = Some("http://127.0.0.1:0".into());
        assert_eq!(
            validate(&config),
            Err("Set a printer port between 1 and 65535.".into())
        );
        let challenge = format!("Digest realm=\"unfinished{}", char::from(92));
        let password = format!("synthetic-{}", std::process::id());
        assert!(
            matches!(digest(&challenge, "user", &password, "GET", "/", 1),
            Err(Error::Refused(message)) if message == "Printer authentication challenge is missing. Read status again.")
        );
    }

    #[test]
    fn digest_fuzz_inputs_preserve_authentication_outcomes() {
        let password = format!("synthetic-{}", std::process::id());
        // Built at run time so no fixed value reaches the hash.
        let nonce = format!("n{}", std::process::id());
        let challenge = format!("Digest realm=r, nonce={nonce}");
        for input in [challenge.clone(), format!("{challenge}\n{password}")] {
            fuzz_digest(input.as_bytes());
            // Without a newline the password is the empty tail of the input, not a literal.
            let (challenge, password) = input
                .split_once('\n')
                .unwrap_or((&input, &input[input.len()..]));
            let expected = md5(&format!(
                "{}:{nonce}:{}",
                md5(&format!("synthetic-user:r:{password}")),
                md5("GET:/api/v1/status")
            ));
            let auth = digest(
                challenge,
                "synthetic-user",
                password,
                "GET",
                "/api/v1/status",
                1,
            )
            .unwrap();
            assert!(auth.contains(&format!("response=\"{expected}\"")));
            assert!(!auth.contains("cnonce="));
        }
        fuzz_digest(b"Basic realm=r");
        assert!(
            matches!(digest("Basic realm=r", "synthetic-user", &password, "GET", "/", 1),
            Err(Error::Refused(message)) if message == "Printer requires authentication. Check printer credentials.")
        );
        // Invalid UTF-8 and oversized buffers are rejected before Digest parsing.
        fuzz_digest(&[0xff]);
        fuzz_digest(&vec![b'x'; 65_537]);
    }

    #[tokio::test]
    async fn malformed_requests_send_nothing_and_bad_replies_are_unavailable() {
        for reply in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n{}".to_vec(),
            [
                b"HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n".as_slice(),
                &vec![b'x'; 1_048_577],
            ]
            .concat(),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            // The test proxy serves one tunnel, so each request gets its own client.
            let mut clients = Vec::new();
            for _ in 0..2 {
                clients.push(
                    Client::new(crate::config::Printer {
                        url: Some(format!("http://{address}")),
                        api_key: Some(format!("synthetic-{}", std::process::id())),
                        proxy: Some(test_proxy::spawn(Some(address.to_string()), 200, false).await),
                        ..Default::default()
                    })
                    .unwrap(),
                );
            }
            let server = tokio::spawn(async move {
                // The invalid request opens a connection but must send no HTTP bytes.
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut byte = [0];
                // The tunnel may close cleanly or reset; either way no byte arrives.
                assert!(matches!(socket.read(&mut byte).await, Ok(0) | Err(_)));
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                assert!(head(&mut socket).await);
                // The client may close as soon as its response limit is exceeded.
                let _ = socket.get_mut().write_all(&reply).await;
            });
            assert!(
                matches!(clients[0].request(Method::GET, "/invalid\npath", Bytes::new(), false).await,
                Err(Error::Refused(message)) if message == "Check printer credentials.")
            );
            assert!(matches!(
                clients[1].json("/api/v1/status").await,
                Err(Error::Unavailable)
            ));
            tokio::time::timeout(Duration::from_secs(30), server)
                .await
                .unwrap()
                .unwrap();
            for client in clients {
                client.shutdown().await;
            }
        }
    }

    #[tokio::test]
    async fn terminal_cache_evicts_oldest_without_refreshing_duplicates() {
        let current = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let observed = current.clone();
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let id = observed.load(std::sync::atomic::Ordering::SeqCst);
            async move {
                axum::Json(if uri.path() == "/api/v1/status" {
                    serde_json::json!({"printer":{"state":"FINISHED"},"job":{"id":id}})
                } else {
                    serde_json::json!({"id":id,"file":{"name":"test.gcode"}})
                })
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = Client::new(crate::config::Printer {
            url: Some(format!("http://{address}")),
            api_key: Some(format!("synthetic-{}", std::process::id())),
            proxy: Some(test_proxy::spawn(Some(address.to_string()), 200, false).await),
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        for id in 0..64 {
            current.store(id, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(
                client.snapshot().await.unwrap().printer.state,
                PrinterState::Idle
            );
        }
        current.store(0, std::sync::atomic::Ordering::SeqCst);
        client.snapshot().await.unwrap();
        assert_eq!(client.terminal.lock().unwrap().len(), 64);
        current.store(64, std::sync::atomic::Ordering::SeqCst);
        client.snapshot().await.unwrap();
        assert_eq!(client.terminal("0", "test.gcode"), None);
        for id in 1..=64 {
            assert_eq!(
                client.terminal(&id.to_string(), "test.gcode"),
                Some(JobState::Done)
            );
        }
        assert_eq!(client.terminal.lock().unwrap().len(), 64);
        client.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn proxy_status_and_upload_http_and_https() {
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::sync::Arc;
        for https in [false, true] {
            let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
            let server_config = rustls::ServerConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                        cert.signing_key.serialize_der(),
                    )),
                )
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                for upload in [false, true] {
                    let (socket, _) = listener.accept().await.unwrap();
                    let stream: Box<dyn Stream> = if https {
                        Box::new(
                            tokio_rustls::TlsAcceptor::from(Arc::new(server_config.clone()))
                                .accept(socket)
                                .await
                                .unwrap(),
                        )
                    } else {
                        Box::new(socket)
                    };
                    let mut socket = BufReader::new(stream);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    assert!(headers.to_lowercase().contains("x-api-key: printer-secret"));
                    assert!(!headers.to_lowercase().contains("proxy-authorization:"));
                    if upload {
                        assert!(headers.starts_with("PUT /api/v1/files/usb/test.gcode "));
                        let mut body = [0; 4];
                        socket.read_exact(&mut body).await.unwrap();
                        assert_eq!(&body, b"G28\n");
                    } else {
                        assert!(headers.starts_with("GET /api/v1/status "));
                    }
                    socket
                        .get_mut()
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                        .await
                        .unwrap();
                }
            });
            let mut client = Client::new(crate::config::Printer {
                url: Some(format!(
                    "{}://{address}",
                    if https { "https" } else { "http" }
                )),
                proxy: Some(test_proxy::spawn(Some(address.to_string()), 200, false).await),
                api_key: Some("printer-secret".into()),
                ..Default::default()
            })
            .unwrap();
            let mut roots = rustls::RootCertStore::empty();
            roots.add(cert.cert.der().clone()).unwrap();
            client.tls = Arc::new(
                rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            );
            client.json("/api/v1/status").await.unwrap();
            client.config.proxy =
                Some(test_proxy::spawn(Some(address.to_string()), 200, false).await);
            let (status, _) = client
                .request(
                    Method::PUT,
                    "/api/v1/files/usb/test.gcode",
                    Bytes::from_static(b"G28\n"),
                    true,
                )
                .await
                .unwrap();
            assert_eq!(status, StatusCode::OK);
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn proxy_refusals_are_actionable_and_private() {
        let printer_password = format!("synthetic-{}", std::process::id());
        for code in [403, 407, 502] {
            let client = Client::new(crate::config::Printer {
                url: Some("http://127.0.0.1:1".into()),
                proxy: Some(test_proxy::spawn(None, code, false).await),
                username: Some("printer-user".into()),
                password: Some(printer_password.clone()),
                ..Default::default()
            })
            .unwrap();
            let error = format!("{:?}", client.json("/api/v1/status").await.unwrap_err());
            assert!(error.contains("Check"));
            for secret in [
                "proxy-user",
                "proxy-password",
                "printer-user",
                printer_password.as_str(),
                "127.0.0.1",
            ] {
                assert!(!error.contains(secret), "{error}");
            }
        }
    }

    #[test]
    fn digest_variants_and_refusals() {
        let password = format!("synthetic-{}", std::process::id());
        for (challenge, message) in [
            ("Basic realm=test", "Printer requires authentication. Check printer credentials."),
            ("Digest nonce=n", "Printer authentication details are missing. Check printer compatibility and read status again."),
            ("Digest realm=r", "Printer authentication challenge is missing. Read status again."),
            ("Digest realm=r, nonce=\"\"", "Printer authentication challenge is missing. Read status again."),
            (
                "Digest realm=r, nonce=n, algorithm=SHA-256",
                "Printer authentication algorithm is not supported yet. Choose a supported printer authentication method.",
            ),
            (
                "Digest realm=r, nonce=n, qop=auth-int",
                "Printer authentication protection is not supported yet. Choose a supported printer authentication method.",
            ),
        ] {
            assert!(
                matches!(digest(challenge, "user", &password, "GET", "/", 1),
                Err(Error::Refused(actual)) if actual == message)
            );
        }
        for algorithm in ["MD5", "MD5-sess"] {
            for qop in ["", ", qop=\"auth-int, auth\""] {
                let challenge = format!("Digest realm=\"r\\\"x\", nonce=n, algorithm={algorithm}, opaque=\"o\\\\p\"{qop}");
                let auth = digest(&challenge, "u", &password, "GET", "/", 7).unwrap();
                let fields: std::collections::HashMap<_, _> = auth
                    .strip_prefix("Digest ")
                    .unwrap()
                    .split(", ")
                    .filter_map(|v| v.split_once('='))
                    .map(|(k, v)| (k, v.trim_matches('"')))
                    .collect();
                let cnonce = fields.get("cnonce").copied().unwrap_or_default();
                let initial = md5(&format!("u:r\"x:{password}"));
                let ha1 = if algorithm == "MD5-sess" {
                    md5(&format!("{initial}:n:{cnonce}"))
                } else {
                    initial
                };
                let ha2 = md5("GET:/");
                let expected = if qop.is_empty() {
                    md5(&format!("{ha1}:n:{ha2}"))
                } else {
                    md5(&format!("{ha1}:n:00000007:{cnonce}:auth:{ha2}"))
                };
                assert_eq!(fields.get("response"), Some(&expected.as_str()));
                assert!(auth.contains("opaque=\"o\\\\p\""));
                assert_eq!(fields.contains_key("qop"), !qop.is_empty());
                assert_eq!(
                    fields.contains_key("cnonce"),
                    !qop.is_empty() || algorithm == "MD5-sess"
                );
            }
        }
    }

    #[tokio::test]
    async fn https_status_authentication_and_certificate_trust() {
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::sync::Arc;
        for (digest_auth, trusted) in [(true, true), (false, true), (false, false)] {
            let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
            let server_config = rustls::ServerConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                        cert.signing_key.serialize_der(),
                    )),
                )
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = Client::new(crate::config::Printer {
                url: Some(format!("https://{}", listener.local_addr().unwrap())),
                proxy: Some(
                    test_proxy::spawn(Some(listener.local_addr().unwrap().to_string()), 200, false)
                        .await,
                ),
                api_key: (!digest_auth).then(|| "synthetic-key".into()),
                username: digest_auth.then(|| "synthetic-user".into()),
                password: digest_auth.then(|| format!("synthetic-{}", std::process::id())),
                ..Default::default()
            })
            .unwrap();
            if trusted {
                let mut roots = rustls::RootCertStore::empty();
                roots.add(cert.cert.der().clone()).unwrap();
                client.tls = Arc::new(
                    rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .with_root_certificates(roots)
                        .with_no_client_auth(),
                );
            }
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let tls = tokio_rustls::TlsAcceptor::from(Arc::new(server_config))
                    .accept(socket)
                    .await;
                if !trusted {
                    assert!(tls.is_err());
                    return;
                }
                let mut socket = BufReader::new(tls.unwrap());
                // Both status reads, including the Digest challenge, reuse one TLS connection.
                for request in 0..if digest_auth { 3 } else { 2 } {
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    assert!(headers.starts_with("GET /api/v1/status "));
                    if digest_auth && request == 0 {
                        assert!(!headers.to_lowercase().contains("authorization:"));
                        socket.get_mut().write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"test\", nonce=\"nonce\", qop=\"auth\"\r\nContent-Length: 0\r\n\r\n").await.unwrap();
                    } else {
                        if digest_auth {
                            assert!(headers.contains("Digest username=\"synthetic-user\""));
                            assert!(headers.contains(&format!("nc={request:08x}")));
                        } else {
                            assert!(headers.to_lowercase().contains("x-api-key: synthetic-key"));
                        }
                        socket.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 28\r\n\r\n{\"printer\":{\"state\":\"IDLE\"}}").await.unwrap();
                    }
                }
            });
            if trusted {
                for _ in 0..2 {
                    assert_eq!(
                        client.json("/api/v1/status").await.unwrap()["printer"]["state"],
                        "IDLE"
                    );
                }
            } else {
                let error = client.json("/api/v1/status").await.unwrap_err();
                assert!(
                    matches!(error, Error::Refused(ref message) if message.contains("certificate trust and hostname"))
                );
            }
            server.await.unwrap();
        }
    }

    /// Reads one request head, which these tests send without a body.
    async fn head(socket: &mut BufReader<tokio::net::TcpStream>) -> bool {
        loop {
            let mut line = String::new();
            if socket.read_line(&mut line).await.unwrap_or(0) == 0 {
                return false;
            }
            if line == "\r\n" {
                return true;
            }
        }
    }

    #[tokio::test]
    async fn stale_nonce_retry_connect_failure_preserves_uncertain_delivery() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(crate::config::Printer {
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            username: Some("synthetic".into()),
            // The fake server never checks it; a per-run value keeps real-looking secrets out.
            password: Some(format!("synthetic-{}", std::process::id())),
            ..Default::default()
        })
        .unwrap();
        *client.authentication.lock().await = Some((
            "Digest realm=\"test\", nonce=\"old\", qop=\"auth\"".into(),
            0,
        ));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            // Refuse all subsequent connections before delivering the stale nonce.
            drop(listener);
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(line, "PUT /api/v1/job/1/pause HTTP/1.1\r\n");
            assert!(head(&mut socket).await);
            socket.get_mut().write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"test\", nonce=\"fresh\", qop=\"auth\", stale=true\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            socket.get_mut().shutdown().await.unwrap();
        });
        let error = tokio::time::timeout(
            Duration::from_secs(45),
            client.request(Method::PUT, "/api/v1/job/1/pause", Bytes::new(), false),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(matches!(error, Error::Refused(_)), "{error:?}");
        let document = crate::error_reply::CliError::from(error).document();
        assert_ne!(document.get("sent"), Some(&serde_json::json!(false)));
        server.await.unwrap();
        client.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn staged_file_cleanup_survives_completed_dispatch_and_expired_budget() {
        // Keep virtual time under explicit control while loopback I/O is pending.
        let clock = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(crate::config::Printer {
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            api_key: Some("synthetic".into()),
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(
                line,
                "DELETE /api/v1/files/usb/dutchman-synthetic.gcode HTTP/1.1\r\n"
            );
            assert!(head(&mut socket).await);
            socket
                .get_mut()
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            crate::stop_deadline::run(async {
                crate::stop_deadline::dispatched();
                tokio::time::advance(Duration::from_secs(5)).await;
                client
                    .request(
                        Method::DELETE,
                        "/api/v1/files/usb/dutchman-synthetic.gcode",
                        Bytes::new(),
                        false,
                    )
                    .await
            }),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap().0, StatusCode::NO_CONTENT);
        server.await.unwrap();
        client.shutdown().await;
        clock.abort();
    }

    #[tokio::test]
    async fn stop_overtakes_a_stalled_authenticated_request() {
        for digest_auth in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = std::sync::Arc::new(
                Client::new(crate::config::Printer {
                    url: Some(format!("http://{}", listener.local_addr().unwrap())),
                    api_key: (!digest_auth).then(|| "synthetic".into()),
                    username: digest_auth.then(|| "synthetic-user".into()),
                    password: digest_auth.then(|| "synthetic-password".into()),
                    ..Default::default()
                })
                .unwrap(),
            );
            if digest_auth {
                *client.authentication.lock().await =
                    Some(("Digest realm=\"r\", nonce=\"n\", qop=\"auth\"".into(), 0));
            }
            let pending = {
                let client = client.clone();
                tokio::spawn(async move {
                    client
                        .request(
                            Method::PUT,
                            "/api/v1/files/local/test.gcode",
                            Bytes::new(),
                            true,
                        )
                        .await
                })
            };
            let (socket, _) = tokio::time::timeout(Duration::from_secs(30), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut stalled = BufReader::new(socket);
            assert!(head(&mut stalled).await);
            let stop = {
                let client = client.clone();
                tokio::spawn(async move {
                    client
                        .request(Method::DELETE, "/api/v1/job/1", Bytes::new(), false)
                        .await
                })
            };
            let (socket, _) = tokio::time::timeout(Duration::from_secs(15), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("DELETE /api/v1/job/1 "));
            assert!(head(&mut socket).await);
            socket
                .get_mut()
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            assert_eq!(stop.await.unwrap().unwrap().0, StatusCode::NO_CONTENT);
            // Finish the held reply as well, rather than resetting an unread socket.
            stalled
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .unwrap();
            assert!(pending.await.unwrap().is_ok());
            client.shutdown().await;
        }
    }

    #[tokio::test]
    async fn shutdown_closes_keep_alive_without_sending_a_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(crate::config::Printer {
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
            api_key: Some("synthetic".into()),
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            assert!(head(&mut socket).await);
            socket
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            let mut byte = [0u8; 1];
            assert_eq!(socket.read(&mut byte).await.unwrap(), 0);
        });
        client
            .request(Method::GET, "/api/v1/status", Bytes::new(), false)
            .await
            .unwrap();
        client.shutdown().await;
        client.shutdown().await;
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .unwrap()
            .unwrap();
        assert!(client
            .request(Method::GET, "/api/v1/status", Bytes::new(), false)
            .await
            .is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn stop_waiting_for_replacement_connection_obeys_original_budget() {
        for expired in [true, false] {
            let clock = tokio::spawn(async {
                loop {
                    tokio::task::yield_now().await;
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = std::sync::Arc::new(
                Client::new(crate::config::Printer {
                    url: Some(format!("http://{}", listener.local_addr().unwrap())),
                    api_key: Some("synthetic".into()),
                    ..Default::default()
                })
                .unwrap(),
            );
            let server = tokio::spawn(async move {
                let mut deletes = 0;
                // Prime the connection, optionally receive Stop, then receive a
                // fresh read proving that the replacement connection works.
                for _ in 0..(2 + usize::from(!expired)) {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = BufReader::new(socket);
                    let mut line = String::new();
                    socket.read_line(&mut line).await.unwrap();
                    deletes += usize::from(line.starts_with("DELETE /api/v1/job/1 "));
                    assert!(head(&mut socket).await);
                    socket
                        .get_mut()
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await
                        .unwrap();
                    // Drain rather than resetting a socket with unread data.
                    let mut rest = Vec::new();
                    socket.read_to_end(&mut rest).await.unwrap();
                    assert!(rest.is_empty());
                }
                assert_eq!(deletes, usize::from(!expired));
            });
            client
                .request(Method::GET, "/api/v1/status", Bytes::new(), false)
                .await
                .unwrap();
            // The old socket has closed. Hold replacement acquisition until
            // either side of the original four-second send deadline.
            let held = client.connection.lock().await;
            let (entered, ready) = tokio::sync::oneshot::channel();
            let stop = tokio::spawn({
                let client = client.clone();
                async move {
                    crate::stop_deadline::run(async {
                        entered.send(()).unwrap();
                        client
                            .request(Method::DELETE, "/api/v1/job/1", Bytes::new(), false)
                            .await
                    })
                    .await
                }
            });
            ready.await.unwrap();
            tokio::time::advance(Duration::from_secs(if expired { 5 } else { 1 })).await;
            if expired {
                assert_eq!(stop.await.unwrap().unwrap_err().to_string(),
                    "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.");
                drop(held);
            } else {
                drop(held);
                stop.await.unwrap().unwrap();
            }
            client
                .request(Method::GET, "/api/v1/status", Bytes::new(), false)
                .await
                .unwrap();
            client.shutdown().await;
            server.await.unwrap();
            clock.abort();
        }
    }

    #[tokio::test]
    async fn closed_keep_alive_retries_reads_once_and_sends_controls_on_a_fresh_socket() {
        for method in [Method::GET, Method::POST] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = accepted.clone();
            let reused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = reused.clone();
            let server = tokio::spawn(async move {
                // The first connection answers once, then drops the next request unanswered,
                // as a printer does when it closes an idle keep-alive socket.
                let (socket, _) = listener.accept().await.unwrap();
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut socket = BufReader::new(socket);
                assert!(head(&mut socket).await);
                socket
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await
                    .unwrap();
                seen.store(head(&mut socket).await, std::sync::atomic::Ordering::SeqCst);
                drop(socket);
                while let Ok((socket, _)) = listener.accept().await {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let mut socket = BufReader::new(socket);
                    if head(&mut socket).await {
                        let _ = socket
                            .get_mut()
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await;
                    }
                }
            });
            let client = Client::new(crate::config::Printer {
                url: Some(url),
                api_key: Some("synthetic".into()),
                ..Default::default()
            })
            .unwrap();
            let first = client
                .raw(
                    Method::GET,
                    "/api/v1/status",
                    Bytes::new(),
                    None,
                    false,
                    STATUS_TIMEOUT,
                )
                .await;
            assert!(first.is_ok());
            let second = client
                .raw(
                    method.clone(),
                    "/api/v1/status",
                    Bytes::new(),
                    None,
                    false,
                    STATUS_TIMEOUT,
                )
                .await;
            // A read tries the idle socket and repeats once; a control goes straight to a new
            // socket, so the closed one never sees it and it is sent exactly once.
            assert!(second.is_ok());
            assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2);
            assert_eq!(
                reused.load(std::sync::atomic::Ordering::SeqCst),
                method == Method::GET
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn terminal_observations_survive_later_idle_reads() {
        for (wire, outcome) in [
            ("FINISHED", JobState::Done),
            ("STOPPED", JobState::Cancelled),
        ] {
            let state = std::sync::Arc::new(tokio::sync::Mutex::new(wire));
            let observed = state.clone();
            let app = axum::Router::new().fallback(move |uri: Uri| {
                let observed = observed.clone();
                async move {
                    let wire = *observed.lock().await;
                    axum::Json(if uri.path() == "/api/v1/status" {
                        if wire == "IDLE" {
                            serde_json::json!({"printer":{"state":"IDLE"}})
                        } else {
                            serde_json::json!({"printer":{"state":wire},"job":{"id":41}})
                        }
                    } else {
                        serde_json::json!({"id":41,"file":{"name":"test.gcode"}})
                    })
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = Client::new(crate::config::Printer {
                url: Some(format!("http://{}", listener.local_addr().unwrap())),
                api_key: Some("synthetic".into()),
                ..Default::default()
            })
            .unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            client.snapshot().await.unwrap();
            *state.lock().await = "IDLE";
            assert_eq!(
                client.snapshot().await.unwrap().printer.state,
                PrinterState::Idle
            );
            assert_eq!(client.terminal("41", "test.gcode"), Some(outcome));
            assert_eq!(client.terminal("41", "other.gcode"), None);
            server.abort();
        }
    }

    #[tokio::test]
    async fn upload_progress_outlasts_idle_limit_and_stalled_socket_is_discarded() {
        let _clock = super::frozen_time::FrozenTime::new();
        for stalled in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                loop {
                    let mut line = String::new();
                    socket.read_line(&mut line).await.unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                if stalled {
                    // Headers have arrived: expire the unchanged upload/reply budgets.
                    loop {
                        tokio::time::advance(Duration::from_secs(61)).await;
                        tokio::task::yield_now().await;
                    }
                }
                let mut left = 16 << 20;
                let mut bytes = [0; 65536];
                while left > 0 {
                    let n = socket.read(&mut bytes).await.unwrap();
                    assert!(n > 0);
                    left -= n;
                    // Simulate a slow link, independent of command/message ordering.
                    tokio::time::advance(Duration::from_millis(10)).await;
                }
                socket
                    .get_mut()
                    .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            });
            let client = Client::new(crate::config::Printer {
                url: Some(url),
                api_key: Some("synthetic".into()),
                ..Default::default()
            })
            .unwrap();
            let result = client
                .raw(
                    Method::PUT,
                    "/api/v1/files/usb/test.gcode",
                    Bytes::from(vec![1; 16 << 20]),
                    None,
                    true,
                    Duration::from_secs(2),
                )
                .await;
            if stalled {
                assert!(result.is_err());
                assert!(client.connection.lock().await.is_none());
                server.abort();
            } else {
                assert_eq!(result.unwrap().0, StatusCode::CREATED);
                server.await.unwrap();
            }
        }
    }
}

#[cfg(test)]
mod state_mapping_coverage {
    use super::*;
    use serde_json::json;
    #[test]
    fn synthetic_state_branches() {
        for value in [
            json!({}),
            json!({"state":42}),
            json!({"state":""}),
            json!({"state":"unknown"}),
        ] {
            assert_eq!(
                parse_state(value.get("state").and_then(Value::as_str).unwrap_or("")),
                PrinterState::Error,
                "{value}"
            );
        }
        assert_eq!(
            parse_state("IDLE"),
            PrinterState::Idle,
            "input: {:?}",
            "IDLE"
        );
        assert_eq!(
            parse_state("READY"),
            PrinterState::Idle,
            "input: {:?}",
            "READY"
        );
        assert_eq!(
            parse_state("FINISHED"),
            PrinterState::Idle,
            "input: {:?}",
            "FINISHED"
        );
        assert_eq!(
            parse_state("STOPPED"),
            PrinterState::Idle,
            "input: {:?}",
            "STOPPED"
        );
        assert_eq!(
            parse_state("PRINTING"),
            PrinterState::Printing,
            "input: {:?}",
            "PRINTING"
        );
        assert_eq!(
            parse_state("BUSY"),
            PrinterState::Busy,
            "input: {:?}",
            "BUSY"
        );
        assert_eq!(
            parse_state("PAUSED"),
            PrinterState::Paused,
            "input: {:?}",
            "PAUSED"
        );
        assert_eq!(
            parse_state("ATTENTION"),
            PrinterState::Attention,
            "input: {:?}",
            "ATTENTION"
        );
        assert_eq!(
            parse_state("ERROR"),
            PrinterState::Error,
            "input: {:?}",
            "ERROR"
        );
        assert_eq!(
            parse_state("unknown"),
            PrinterState::Error,
            "input: {:?}",
            "unknown"
        );
        assert_eq!(parse_state(""), PrinterState::Error, "input: {:?}", "");
    }
}
