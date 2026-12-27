//! OctoPrint REST transport, handwritten from its public documentation.

use crate::backend::{Error, Printer, PrinterState};
use axum::body::Bytes;
use axum::http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

const STATUS_TIMEOUT: Duration = Duration::from_secs(4);
use crate::proxy::Stream;

struct Observed {
    identity: String,
    dates: std::collections::BTreeMap<String, f64>,
}
pub struct Client {
    config: crate::config::Printer,
    uri: Uri,
    tls: Arc<rustls::ClientConfig>,
    observation: tokio::sync::Mutex<Option<Observed>>,
    changed: std::sync::atomic::AtomicBool,
}
pub struct Snapshot {
    pub printer: Printer,
    pub connection: Value,
    pub job: Value,
    pub ready: bool,
    pub control_ready: bool,
}
fn refuse(message: &str) -> Error {
    Error::Refused(message.into())
}
pub fn validate(config: &crate::config::Printer) -> Result<(), String> {
    crate::proxy::validate(config)?;
    let uri: Uri = config
        .url
        .as_deref()
        .unwrap_or_default()
        .parse()
        .map_err(|_| "Set an OctoPrint http or https URL.")?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.host().is_none()
        || uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || uri.path_and_query().is_some_and(|p| p.query().is_some())
        || uri.path().contains(['%', '\\'])
        || uri.path().split('/').any(|p| matches!(p, "." | ".."))
    {
        return Err("Set an OctoPrint http or https URL without credentials, query, or escaped path segments.".into());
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
    if config.api_key.as_ref().is_none_or(|k| {
        k.is_empty() || k.len() > 1024 || !k.is_ascii() || k.chars().any(char::is_control)
    }) || config.username.is_some()
        || config.password.is_some()
        || config.ca_file.is_some()
        || config.cert_sha256.is_some()
    {
        return Err("Set only api_key for OctoPrint authentication. HTTPS requires a normally trusted certificate.".into());
    }
    Ok(())
}
impl Client {
    pub fn new(config: crate::config::Printer) -> Result<Self, String> {
        validate(&config)?;
        let uri: Uri = config
            .url
            .as_deref()
            .unwrap_or_default()
            .parse()
            .map_err(|_| "Check OctoPrint URL.")?;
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
            tls: Arc::new(tls),
            observation: tokio::sync::Mutex::new(None),
            changed: std::sync::atomic::AtomicBool::new(false),
        })
    }
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Bytes,
        content_type: &str,
        upload: bool,
    ) -> Result<(StatusCode, Bytes), Error> {
        let deadline = if upload {
            Duration::from_secs(30)
        } else {
            STATUS_TIMEOUT
        };
        let (progress, updates) = crate::progress::channel();
        let size = body.len() as u64;
        let operation = async {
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
                        !upload && method == Method::POST && path == "/api/job",
                    )
                })?;
            let stream: Box<dyn Stream> = if https {
                let name = rustls::pki_types::ServerName::try_from(host.to_owned())
                    .map_err(|_| Error::Unavailable)?;
                Box::new(
                    tokio_rustls::TlsConnector::from(self.tls.clone())
                        .connect(name, socket)
                        .await
                        .map_err(|error| {
                            crate::status_detail::certificate(&error);
                            crate::printers::control_connect(
                                Error::Unavailable,
                                !upload && method == Method::POST && path == "/api/job",
                            )
                        })?,
                )
            } else {
                socket
            };
            let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(
                crate::progress::Stream::new(stream, progress),
            ))
            .await
            .map_err(|_| Error::Unavailable)?;
            struct Driver(tokio::task::JoinHandle<()>);
            impl Drop for Driver {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _driver = Driver(tokio::spawn(async move {
                let _ = connection.await;
            }));
            let request = Request::builder()
                .method(method)
                .uri(format!("{}{}", self.uri.path().trim_end_matches('/'), path))
                .header(
                    "Host",
                    self.uri.authority().ok_or(Error::Unavailable)?.as_str(),
                )
                .header(
                    "X-Api-Key",
                    self.config.api_key.as_deref().unwrap_or_default(),
                )
                .header("Accept", "application/json")
                .header("Content-Type", content_type)
                .header("Content-Length", body.len())
                .body(Full::new(body))
                .map_err(|_| Error::Unavailable)?;
            // The command path, not the full URI, so a prefixed printer URL is still bounded.
            if request.method() == Method::POST && path == "/api/job" {
                crate::stop_deadline::sending()?;
            }
            let response = sender
                .send_request(request)
                .await
                .map_err(|_| Error::Unavailable)?;
            let code = response.status();
            // Backend bodies and redirects are never forwarded to callers or followed.
            if matches!(code, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Err(Error::Authentication);
            }
            let bytes = Limited::new(response.into_body(), 1 << 20)
                .collect()
                .await
                .map_err(|_| Error::Unavailable)?
                .to_bytes();
            Ok((code, bytes))
        };
        if upload {
            crate::progress::timeout(deadline, crate::progress::REPLY, updates, size, operation)
                .await
                .map_err(|_| Error::Unavailable)?
        } else {
            tokio::time::timeout(deadline, operation)
                .await
                .map_err(|_| crate::status_detail::timed_out())?
        }
    }
    pub async fn json(&self, path: &str) -> Result<Value, Error> {
        let (code, bytes) = self
            .request(Method::GET, path, Bytes::new(), "application/json", false)
            .await?;
        if code != StatusCode::OK {
            return Err(Error::Unavailable);
        }
        self.config
            .private_reply(crate::status_detail::json(&bytes)?)
    }
    pub async fn command(&self, path: &str, value: Value) -> Result<(), Error> {
        let body = serde_json::to_vec(&value).map_err(|_| Error::Unavailable)?;
        let (code, _) = self
            .request(Method::POST, path, body.into(), "application/json", false)
            .await?;
        if code != StatusCode::NO_CONTENT {
            return Err(refuse(
                "OctoPrint refused the command. Read fresh status before another action.",
            ));
        }
        Ok(())
    }
    pub async fn upload(&self, filename: &str, bytes: &[u8]) -> Result<(), Error> {
        if !filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        {
            return Err(Error::Unavailable);
        }
        let boundary = format!("dutchman{}", crate::new_job_id().map_err(Error::Failed)?);
        if bytes
            .windows(boundary.len())
            .any(|b| b == boundary.as_bytes())
        {
            return Err(Error::Unavailable);
        }
        let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"select\"\r\n\r\nfalse\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"print\"\r\n\r\nfalse\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (code, reply) = self
            .request(
                Method::POST,
                "/api/files/local",
                body.into(),
                &format!("multipart/form-data; boundary={boundary}"),
                true,
            )
            .await?;
        let reply: Value = serde_json::from_slice(&reply).map_err(|_| {
            refuse("OctoPrint upload validation failed. Read status and inspect storage.")
        })?;
        if code != StatusCode::CREATED
            || reply.get("done").and_then(Value::as_bool) != Some(true)
            || reply.get("effectiveSelect").and_then(Value::as_bool) == Some(true)
            || reply.get("effectivePrint").and_then(Value::as_bool) == Some(true)
        {
            return Err(refuse(
                "OctoPrint upload validation failed. Read status and inspect storage.",
            ));
        }
        Ok(())
    }
    pub fn acknowledge(&self) {
        self.changed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    pub async fn delete(&self, filename: &str) -> Result<(), Error> {
        let (code, _) = self
            .request(
                Method::DELETE,
                &format!("/api/files/local/{filename}"),
                Bytes::new(),
                "application/json",
                false,
            )
            .await?;
        if !matches!(code, StatusCode::NO_CONTENT | StatusCode::NOT_FOUND) {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
    async fn observe(&self, snapshot: &mut Snapshot) -> Result<(), Error> {
        let files = self.json("/api/files?recursive=true").await?;
        let roots = files
            .get("files")
            .and_then(Value::as_array)
            .ok_or(Error::Unavailable)?;
        if roots.len() > 5000 {
            return Err(Error::Unavailable);
        }
        let mut pending: Vec<_> = roots.iter().map(|v| (v, 0)).collect();
        let mut dates = std::collections::BTreeMap::new();
        let mut count = 0;
        while let Some((file, depth)) = pending.pop() {
            count += 1;
            if count > 5000 || depth > 32 || pending.len() > 5000 {
                return Err(Error::Unavailable);
            }
            if let Some(children) = file.get("children").and_then(Value::as_array) {
                pending.extend(children.iter().map(|v| (v, depth + 1)));
            }
            if let Some(date) = history_date(&history(file)) {
                let path = file
                    .get("path")
                    .or_else(|| file.get("name"))
                    .and_then(Value::as_str)
                    .ok_or(Error::Unavailable)?;
                let origin = file
                    .get("origin")
                    .and_then(Value::as_str)
                    .ok_or(Error::Unavailable)?;
                dates.insert(format!("{origin}/{path}"), date);
            }
        }
        let identity = crate::safety::hash(
            serde_json::to_string(&json!([
                snapshot.printer.state,
                snapshot.printer.detail,
                snapshot.job.pointer("/job/file").map(|f| json!([
                    f.get("origin"),
                    f.get("path"),
                    f.get("name")
                ]))
            ]))
            .map_err(|_| Error::Unavailable)?
            .as_bytes(),
        );
        let mut previous = self.observation.lock().await;
        if let Some(old) = previous.as_ref() {
            if old.identity != identity
                || dates
                    .iter()
                    .any(|(path, date)| old.dates.get(path).is_none_or(|old| date > old))
            {
                self.changed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        *previous = Some(Observed { identity, dates });
        snapshot.printer.needs_clearing =
            Some(self.changed.load(std::sync::atomic::Ordering::SeqCst));
        Ok(())
    }
    pub async fn snapshot(&self) -> Result<Snapshot, Error> {
        tokio::time::timeout(STATUS_TIMEOUT, async {
            let mut snapshot = self.snapshot_in().await?;
            self.observe(&mut snapshot).await?;
            Ok(snapshot)
        })
        .await
        .map_err(|_| crate::status_detail::timed_out())?
    }
    async fn snapshot_in(&self) -> Result<Snapshot, Error> {
        let connection = self.json("/api/connection").await?;
        let connection_state = connection
            .pointer("/current/state")
            .and_then(Value::as_str)
            .ok_or_else(|| { crate::status_detail::record("Reply is missing required printer telemetry. Check the configured printer kind and API URL."); Error::Unavailable })?;
        let job = self.json("/api/job").await?;
        let job_state = job
            .get("state")
            .and_then(Value::as_str)
            .ok_or_else(|| { crate::status_detail::record("Reply is missing required printer telemetry. Check the configured printer kind and API URL."); Error::Unavailable })?;
        let mut printer = self.offline(&Error::Unavailable);
        printer.detail = Some(
            state_text(connection_state)
                .unwrap_or("Unknown printer state")
                .into(),
        );
        if matches!(
            connection_state,
            "Offline" | "Offline after error" | "Error"
        ) || connecting(connection_state)
        {
            printer.state = if matches!(connection_state, "Error" | "Offline after error") {
                PrinterState::Error
            } else if connecting(connection_state) {
                PrinterState::Busy
            } else {
                PrinterState::Offline
            };
            return Ok(Snapshot {
                printer,
                connection,
                job,
                ready: false,
                control_ready: false,
            });
        }
        let data = self.json("/api/printer").await?;
        let flags = data.pointer("/state/flags");
        let text = data
            .pointer("/state/text")
            .and_then(Value::as_str)
            .unwrap_or(job_state);
        printer.state = summary(flags, text);
        printer.detail = Some(state_text(text).unwrap_or("Unknown printer state").into());
        // Display flags take precedence over asynchronously sampled text. Readiness
        // remains stricter: all three resources must agree before starting.
        if printer.state == PrinterState::Idle
            && (connection_state != "Operational"
                || job_state != "Operational"
                || text != "Operational")
        {
            printer.detail = Some("Printer state is changing. Read fresh status.".into());
        }
        printer.job_name = job
            .pointer("/job/file/display")
            .and_then(Value::as_str)
            .or_else(|| job.pointer("/job/file/name").and_then(Value::as_str))
            .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
            .map(str::to_owned);
        printer.job_id = file_identity(&job);
        printer.job_path = job
            .pointer("/job/file/path")
            .and_then(Value::as_str)
            .filter(|path| {
                !path.is_empty()
                    && path.len() <= 1024
                    && !path.chars().any(char::is_control)
                    && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
            })
            .map(str::to_owned);
        printer.progress = job
            .pointer("/progress/completion")
            .and_then(Value::as_f64)
            .filter(|v| (0.0..=100.0).contains(v))
            .map(|v| v / 100.0);
        printer.seconds_left = job
            .pointer("/progress/printTimeLeft")
            .and_then(Value::as_u64);
        printer.slots = crate::slots::octoprint(&data);
        printer.nozzle_temperature = data
            .pointer("/temperature/tool0/actual")
            .and_then(Value::as_f64);
        printer.bed_temperature = data
            .pointer("/temperature/bed/actual")
            .and_then(Value::as_f64);
        let flag = |key: &str| flags.and_then(|v| v.get(key)).and_then(Value::as_bool);
        let control_ready = flags.is_some()
            && flag("operational") == Some(true)
            && !(flag("paused") == Some(true)
                && ["printing", "pausing", "cancelling"]
                    .iter()
                    .any(|k| flag(k) == Some(true)))
            && connection_state == job_state
            && data.pointer("/state/text").and_then(Value::as_str) == Some(job_state)
            && !matches!(printer.state, PrinterState::Error | PrinterState::Offline);
        let ready = control_ready
            && printer.state == PrinterState::Idle
            && printer.detail.as_deref() == Some("Operational");
        Ok(Snapshot {
            control_ready,
            ready,
            printer,
            connection,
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
                if matches!(error, Error::Authentication) {
                    "Authentication failed. Check OctoPrint API key permissions."
                } else {
                    "Fresh OctoPrint telemetry unavailable."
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
    pub async fn review(&self, snapshot: &Snapshot) -> Result<Value, Error> {
        let profiles = self.json("/api/printerprofiles").await?;
        let id = snapshot
            .connection
            .pointer("/current/printerProfile")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                refuse("OctoPrint printer identity is missing. Review its connection and profile.")
            })?;
        let profile = profiles
            .get("profiles")
            .and_then(|p| p.get(id))
            .ok_or_else(|| {
                refuse("OctoPrint printer profile is missing. Review its configuration.")
            })?;
        let version = self.json("/api/version").await?;
        if profile.get("id").and_then(Value::as_str) != Some(id)
            || ["width", "depth", "height"].iter().any(|key| {
                profile
                    .get("volume")
                    .and_then(|v| v.get(key))
                    .and_then(Value::as_f64)
                    .is_none_or(|v| v <= 0.0)
            })
            || profile
                .pointer("/extruder/nozzleDiameter")
                .and_then(Value::as_f64)
                .is_none_or(|v| v <= 0.0)
            || snapshot
                .connection
                .pointer("/current/port")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            || version
                .get("server")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            return Err(refuse("OctoPrint connection, build volume, nozzle, or server version is missing. Review its configuration."));
        }
        if profile.pointer("/extruder/count").and_then(Value::as_u64) != Some(1) {
            return Err(refuse(
                "Material slot assignments are unresolved. Use a reviewed single-extruder printer.",
            ));
        }
        Ok(
            json!({"endpoint":crate::safety::hash(self.config.url.as_deref().unwrap_or_default().as_bytes()), "connection":snapshot.connection.get("current"), "version":version,
            "profile":{"id":profile.get("id"),"model":profile.get("model"),"volume":profile.get("volume"),"extruder":profile.get("extruder"),"heatedBed":profile.get("heatedBed")}}),
        )
    }
}
pub fn file_identity(job: &Value) -> Option<String> {
    let file = job.pointer("/job/file")?;
    let name = file.get("name")?.as_str()?;
    let origin = file.get("origin")?.as_str()?;
    if name.is_empty()
        || name.len() > 256
        || name.chars().any(char::is_control)
        || !matches!(origin, "local" | "sdcard")
    {
        return None;
    }
    Some(format!("{origin}/{name}"))
}
pub fn ready(snapshot: &Snapshot) -> Result<(), Error> {
    if !snapshot.ready
        || snapshot.printer.state != PrinterState::Idle
        || snapshot.printer.detail.as_deref() != Some("Operational")
    {
        return Err(refuse("OctoPrint readiness is unknown, busy, or the serial connection is disconnected. Read fresh status and resolve the printer problem."));
    }
    Ok(())
}
pub fn history(file: &Value) -> Value {
    file.pointer("/prints/last")
        .or_else(|| file.pointer("/print/last"))
        .cloned()
        .unwrap_or(Value::Null)
}

// Only known state text is returned; arbitrary backend messages may contain secrets.
fn state_text(text: &str) -> Option<&str> {
    match text {
        "Operational"
        | "Printing"
        | "Printing from SD"
        | "Starting"
        | "Starting print from SD"
        | "Resuming"
        | "Finishing"
        | "Pausing"
        | "Cancelling"
        | "Paused"
        | "Error"
        | "Offline"
        | "Offline after error"
        | "Opening serial connection"
        | "Connecting"
        | "Detecting"
        | "Detecting serial port"
        | "Detecting baudrate"
        | "Sending file to SD"
        | "Starting to send file to SD"
        | "Transferring file to SD"
        | "Transferring file to printer" => Some(text),
        _ => None,
    }
}
fn connecting(text: &str) -> bool {
    matches!(
        text,
        "Opening serial connection"
            | "Connecting"
            | "Detecting"
            | "Detecting serial port"
            | "Detecting baudrate"
    )
}
fn summary(flags: Option<&Value>, text: &str) -> PrinterState {
    let flag = |key: &str| flags.and_then(|v| v.get(key)).and_then(Value::as_bool);
    if flag("error") == Some(true) || matches!(text, "Error" | "Offline after error") {
        return PrinterState::Error;
    }
    if flag("closedOrError") == Some(true) {
        return PrinterState::Offline;
    }
    // An incomplete flags object is not evidence of readiness or activity.
    if flags.is_some()
        && [
            "operational",
            "printing",
            "paused",
            "pausing",
            "cancelling",
            "error",
            "ready",
            "closedOrError",
        ]
        .iter()
        .any(|key| flag(key).is_none())
    {
        return PrinterState::Error;
    }
    if flag("pausing") == Some(true) || flag("cancelling") == Some(true) {
        return PrinterState::Printing;
    }
    if flag("paused") == Some(true) {
        return PrinterState::Paused;
    }
    if flag("printing") == Some(true) {
        return PrinterState::Printing;
    }
    // These phases can have printing=false while scripts or queued moves finish.
    if matches!(
        text,
        "Starting" | "Starting print from SD" | "Resuming" | "Finishing"
    ) {
        return PrinterState::Printing;
    }
    if connecting(text)
        || matches!(
            text,
            "Sending file to SD"
                | "Starting to send file to SD"
                | "Transferring file to SD"
                | "Transferring file to printer"
        )
    {
        return PrinterState::Busy;
    }
    if flags.is_some() {
        return if flag("operational") == Some(true) && flag("ready") == Some(true) {
            PrinterState::Idle
        } else {
            PrinterState::Offline
        };
    }
    match text {
        "Operational" => PrinterState::Idle,
        "Printing" | "Printing from SD" | "Pausing" | "Cancelling" => PrinterState::Printing,
        "Paused" => PrinterState::Paused,
        _ => PrinterState::Offline,
    }
}
pub fn history_date(history: &Value) -> Option<f64> {
    history
        .get("date")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if let Ok(value) = serde_json::from_slice::<Value>(data) {
        let _ = file_identity(&value);
        let _ = history(&value);
        let _ = history_date(&value);
        let _ = summary(
            value.get("flags"),
            value
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
    }
}

#[cfg(test)]
mod state_mapping_coverage {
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
            .request(
                Method::POST,
                "/api/job",
                Bytes::new(),
                "application/json",
                false
            )
            .await
            .is_ok());
        server.await.unwrap();

        assert!(matches!(
            client
                .request(
                    Method::GET,
                    "/status",
                    Bytes::new(),
                    "application/json",
                    false
                )
                .await,
            Err(Error::Unavailable)
        ));
        assert!(matches!(
            client
                .request(
                    Method::POST,
                    "/api/job",
                    Bytes::new(),
                    "application/json",
                    false
                )
                .await,
            Err(Error::NotSent(_))
        ));
        assert!(matches!(
            client
                .request(
                    Method::GET,
                    "/status",
                    Bytes::new(),
                    "application/json",
                    false
                )
                .await,
            Err(Error::Unavailable)
        ));
    }

    fn transport_client(addr: std::net::SocketAddr) -> Client {
        let config: crate::config::Config = toml::from_str("[backend]\nkind='printers'\n[[printers]]\nkind='octoprint'\nid='test'\nname='Test'\nmodel='Test'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n").unwrap();
        let mut printer = config.printers.into_iter().next().unwrap();
        printer.url = Some(format!("http://{addr}"));
        printer.api_key = Some(format!("synthetic-{}", std::process::id()));

        Client::new(printer).unwrap()
    }

    #[tokio::test]
    async fn invalid_upload_filename_does_not_open_a_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport_client(listener.local_addr().unwrap());
        for name in ["../job.gcode", "job\r\n.gcode", "job name.gcode"] {
            assert!(matches!(
                client.upload(name, b"synthetic").await,
                Err(Error::Unavailable)
            ));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn silent_upload_reply_expires_and_closes_without_retry() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport_client(listener.local_addr().unwrap());
        let request = tokio::spawn(async move {
            client
                .request(
                    Method::POST,
                    "/synthetic-upload",
                    Bytes::from_static(b"synthetic"),
                    "application/octet-stream",
                    true,
                )
                .await
        });
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(15), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(socket.read_u8().await.unwrap());
            assert!(header.len() < 8192);
        }
        let mut body = [0; 9];
        socket.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"synthetic");
        // Start virtual time only after real socket IO completes.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(matches!(request.await.unwrap(), Err(Error::Unavailable)));
        tokio::time::resume();
        let mut remaining = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), socket.read_to_end(&mut remaining))
            .await
            .unwrap()
            .unwrap();
        assert!(remaining.is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn malformed_header_sends_no_http_request() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport_client(listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut byte = [0u8; 1];
            assert_eq!(socket.read(&mut byte).await.unwrap(), 0);
        });
        assert!(matches!(
            client
                .request(Method::GET, "/status", Bytes::new(), "bad\nheader", false)
                .await,
            Err(Error::Unavailable)
        ));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn truncated_response_body_is_unavailable() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport_client(listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
                assert!(request.len() < 8192);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{")
                .await
                .unwrap();
        });
        assert!(matches!(client.snapshot().await, Err(Error::Unavailable)));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn silent_status_reply_expires() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport_client(listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            std::future::pending::<()>().await;
        });
        assert!(matches!(client.snapshot().await, Err(Error::Unavailable)));
        peer.abort();
    }

    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn tls_peer_disconnect_is_unavailable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config: crate::config::Config = toml::from_str("[backend]\nkind='printers'\n[[printers]]\nkind='octoprint'\nid='test'\nname='Test'\nmodel='Test'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n").unwrap();
        let mut printer = config.printers.into_iter().next().unwrap();
        printer.url = Some(format!("https://{addr}"));
        printer.api_key = Some(format!("synthetic-{}", std::process::id()));
        let client = Client::new(printer).unwrap();
        let peer = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
        });
        assert!(matches!(client.snapshot().await, Err(Error::Unavailable)));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn http_peer_disconnect_is_unavailable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config: crate::config::Config = toml::from_str("[backend]\nkind='printers'\n[[printers]]\nkind='octoprint'\nid='test'\nname='Test'\nmodel='Test'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n").unwrap();
        let mut printer = config.printers.into_iter().next().unwrap();
        printer.url = Some(format!("http://{addr}"));
        printer.api_key = Some(format!("synthetic-{}", std::process::id()));
        let client = Client::new(printer).unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            assert!(
                tokio::io::AsyncReadExt::read(&mut socket, &mut request)
                    .await
                    .unwrap()
                    > 0
            );
            drop(socket);
        });
        assert!(matches!(client.snapshot().await, Err(Error::Unavailable)));
        peer.await.unwrap();
    }

    #[test]
    fn invalid_file_identity_is_not_accepted() {
        for (name, origin) in [
            (String::new(), "local"),
            ("x".repeat(257), "local"),
            ("bad\nname".into(), "local"),
            ("part.gcode".into(), "remote"),
        ] {
            assert_eq!(
                file_identity(&json!({"job":{"file":{"name":name,"origin":origin}}})),
                None
            );
        }
    }

    #[test]
    fn synthetic_state_branches() {
        for (text, expected) in [
            ("Error", PrinterState::Error),
            ("Offline after error", PrinterState::Error),
            ("Operational", PrinterState::Idle),
            ("Paused", PrinterState::Paused),
            ("Printing", PrinterState::Printing),
            ("Printing from SD", PrinterState::Printing),
            ("Pausing", PrinterState::Printing),
            ("Cancelling", PrinterState::Printing),
            ("Starting", PrinterState::Printing),
            ("Starting print from SD", PrinterState::Printing),
            ("Resuming", PrinterState::Printing),
            ("Finishing", PrinterState::Printing),
            ("Opening serial connection", PrinterState::Busy),
            ("Connecting", PrinterState::Busy),
            ("Detecting", PrinterState::Busy),
            ("Detecting serial port", PrinterState::Busy),
            ("Detecting baudrate", PrinterState::Busy),
            ("Sending file to SD", PrinterState::Busy),
            ("Starting to send file to SD", PrinterState::Busy),
            ("Transferring file to SD", PrinterState::Busy),
            ("Transferring file to printer", PrinterState::Busy),
            ("unknown", PrinterState::Offline),
            ("", PrinterState::Offline),
        ] {
            assert_eq!(summary(None, text), expected, "{text}");
        }
        let base = json!({"operational":true,"ready":true,"printing":false,"paused":false,"pausing":false,"cancelling":false,"error":false,"closedOrError":false});
        assert_eq!(summary(Some(&base), "Operational"), PrinterState::Idle);
        for (key, value, expected) in [
            ("error", true, PrinterState::Error),
            ("closedOrError", true, PrinterState::Offline),
            ("pausing", true, PrinterState::Printing),
            ("cancelling", true, PrinterState::Printing),
            ("paused", true, PrinterState::Paused),
            ("printing", true, PrinterState::Printing),
            ("operational", false, PrinterState::Offline),
            ("ready", false, PrinterState::Offline),
        ] {
            let mut reply = base.clone();
            reply[key] = json!(value);
            assert_eq!(summary(Some(&reply), "Operational"), expected);
        }
        for key in base.as_object().unwrap().keys() {
            let mut reply = base.clone();
            reply.as_object_mut().unwrap().remove(key);
            assert_eq!(summary(Some(&reply), "Operational"), PrinterState::Error);
            for invalid in [json!(""), json!("unknown"), json!(42), json!(null)] {
                let mut reply = base.clone();
                reply[key] = invalid;
                assert_eq!(summary(Some(&reply), "Operational"), PrinterState::Error);
            }
        }
        for invalid in [json!({}), json!(42), json!("")] {
            assert_eq!(summary(Some(&invalid), ""), PrinterState::Error);
        }
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn prefixed_url_cancel_held_past_deadline_is_not_reported_unsent() {
        use tokio::io::AsyncReadExt;
        // Keep the runtime busy so paused time moves only when the test advances it.
        let clock = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen, mut request_line) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![0; 4096];
            let read = socket.read(&mut bytes).await.unwrap();
            let text = String::from_utf8_lossy(&bytes[..read]).into_owned();
            seen.send(text.lines().next().unwrap_or_default().to_owned())
                .unwrap();
            // Hold the reply: the command reached the printer.
            std::future::pending::<()>().await;
        });
        let client = Client::new(crate::config::Printer {
            id: "test".into(),
            name: "Test".into(),
            model: "Test".into(),
            kind: Some("octoprint".into()),
            url: Some(format!("http://{address}/octoprint")),
            api_key: Some("synthetic".into()),
            ..Default::default()
        })
        .unwrap();
        let operation = tokio::spawn(async move {
            crate::stop_deadline::run(async {
                client
                    .request(
                        Method::POST,
                        "/api/job",
                        Bytes::from_static(br#"{"command":"cancel"}"#),
                        "application/json",
                        false,
                    )
                    .await
            })
            .await
        });
        assert_eq!(
            request_line.recv().await.unwrap(),
            "POST /octoprint/api/job HTTP/1.1"
        );
        tokio::time::advance(Duration::from_secs(5)).await;
        let result = operation.await.unwrap();
        assert!(
            !matches!(result, Err(Error::NotSent(_))),
            "a sent cancel was reported unsent: {result:?}"
        );
        server.abort();
        clock.abort();
    }
}
