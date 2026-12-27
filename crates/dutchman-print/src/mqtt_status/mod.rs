//! Optional outbound-only MQTT telemetry. No command topics or subscriptions exist.
use rumqttc::{AsyncClient, Event, Incoming, LastWill, MqttOptions, QoS, Transport};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::Read, path::PathBuf, time::Duration};
use tokio::sync::watch;

#[derive(Clone, Deserialize)]
pub struct Config {
    pub host: String,
    #[serde(default = "port")]
    pub port: u16,
    #[serde(default)]
    pub tls: bool,
    pub ca_file: Option<PathBuf>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub password_file: Option<PathBuf>,
    #[serde(default = "prefix")]
    pub topic_prefix: String,
    #[serde(default)]
    pub discovery: bool,
}
fn port() -> u16 {
    1883
}
fn prefix() -> String {
    "dutchman_print".into()
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.is_empty()
            || self.host.len() > 253
            || self.port == 0
            || self.topic_prefix.is_empty()
            || self.topic_prefix.len() > 128
            || !self
                .topic_prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || (self.password.is_some() && self.password_file.is_some())
            || ((self.password.is_some() || self.password_file.is_some()) && self.user.is_none())
            || (self.tls && self.ca_file.is_none())
            || (self.ca_file.is_some() && !self.tls)
            || self.password.as_ref().is_some_and(|p| p.len() > 4096)
            || self.user.as_ref().is_some_and(|p| p.len() > 4096)
        {
            return Err("Check [mqtt]: set host, port and a short topic_prefix using letters, digits, underscore or hyphen; choose password or password_file and enable TLS for ca_file.".into());
        }
        Ok(())
    }
    fn options(&self, check: bool) -> Result<MqttOptions, String> {
        self.validate()?;
        let mut options = MqttOptions::new(
            format!(
                "{}_{}",
                self.topic_prefix,
                if check { "check" } else { "status" }
            ),
            &self.host,
            self.port,
        );
        options.set_keep_alive(Duration::from_secs(15));
        options.set_max_packet_size(65536, 65536);
        if !check {
            options.set_last_will(LastWill::new(
                format!("{}/availability", self.topic_prefix),
                "offline",
                QoS::AtLeastOnce,
                true,
            ));
        }
        let password = if let Some(path) = &self.password_file {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let metadata = std::fs::metadata(path).map_err(|_| {
                    "Cannot inspect MQTT password_file. Check its path and permissions."
                })?;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(
                        "MQTT password_file is accessible to others. Run chmod 600 on it.".into(),
                    );
                }
            }
            let bytes = read(path, 4096).map_err(|_| "Cannot read MQTT password_file. Check its path, permissions and size (at most 4096 bytes).")?;
            Some(
                String::from_utf8(bytes)
                    .map_err(|_| "MQTT password_file must be UTF-8. Save it as plain text.")?
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
            )
        } else {
            self.password.clone()
        };
        if let Some(user) = &self.user {
            options.set_credentials(user, password.unwrap_or_default());
        }
        if self.tls {
            let path = self.ca_file.as_ref().ok_or(
                "Set mqtt.ca_file to the broker's PEM CA certificate when TLS is enabled.",
            )?;
            let bytes = read(path, 1 << 20).map_err(|_| {
                "Cannot read MQTT ca_file. Check its path, permissions and size (at most 1 MiB)."
            })?;
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_pemfile::certs(&mut bytes.as_slice()) {
                roots
                    .add(
                        cert.map_err(|_| "Cannot read MQTT CA certificate. Use PEM certificates.")?,
                    )
                    .map_err(|_| "Cannot trust MQTT CA certificate. Check the PEM file.")?;
            }
            if roots.is_empty() {
                return Err(
                    "MQTT ca_file has no certificates. Add the broker's CA certificate.".into(),
                );
            }
            let tls = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .map_err(|_| "Cannot configure MQTT TLS. Check the TLS configuration.")?
                .with_root_certificates(roots)
                .with_no_client_auth();
            options.set_transport(Transport::tls_with_config(tls.into()));
        }
        Ok(options)
    }
}
fn read(path: &std::path::Path, cap: usize) -> std::io::Result<Vec<u8>> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("Use a regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(std::io::Error::other("File exceeds limit"));
    }
    Ok(bytes)
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub printers: Vec<Reading>,
    pub queue_length: usize,
    pub last_ended: Value,
}
/// Last successful observation, with a monotonic age independent of clock changes.
#[derive(Clone)]
pub struct Reading {
    pub printer: crate::backend::Printer,
    read_at: Option<tokio::time::Instant>,
    unix_seconds: Option<u64>,
}
impl Reading {
    pub(crate) fn available(&self) -> bool {
        self.read_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
    }
    fn older_than(&self, age: Duration) -> bool {
        self.read_at.is_none_or(|at| at.elapsed() >= age)
    }
    fn new(printer: crate::backend::Printer) -> Self {
        let good = !matches!(printer.state, crate::backend::PrinterState::Offline);
        Self {
            printer,
            read_at: good.then(tokio::time::Instant::now),
            unix_seconds: good.then(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            }),
        }
    }
}
/// Observations only: this never reads a backend or grants permission for an action.
#[derive(Default)]
pub(crate) struct Readings(std::sync::Mutex<BTreeMap<String, Reading>>);
impl Readings {
    pub(crate) fn observe_raw(&self, printer: &crate::backend::Printer) {
        // Notification polling must not extend a bed acknowledgement. It can supply
        // measurements, but cannot say whether the shared safety policy needs clearing.
        let mut printer = printer.clone();
        printer.needs_clearing = None;
        printer.needs_clearing_reason = None;
        self.observe(&printer);
    }
    pub(crate) fn observe(&self, printer: &crate::backend::Printer) {
        let mut readings = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if (readings.len() < 64 || readings.contains_key(&printer.id))
            && printer.id.len() <= 256
            && printer.name.len() <= 256
        {
            let reading = Reading::new(printer.clone());
            if reading.read_at.is_some() || !readings.contains_key(&printer.id) {
                readings.insert(printer.id.clone(), reading);
            }
        }
    }
    pub(crate) fn needs_refresh(&self, age: Duration) -> bool {
        let readings = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        readings.is_empty() || readings.values().any(|reading| reading.older_than(age))
    }
    pub(crate) fn snapshot(&self) -> Vec<Reading> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }
}
fn timestamp(seconds: u64) -> Option<String> {
    i64::try_from(seconds)
        .ok()
        .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
}
const FIELDS: &[(&str, Option<&str>)] = &[
    ("last_read_at", None),
    ("state", None),
    ("detail", None),
    ("progress", Some("%")),
    ("seconds_left", Some("s")),
    ("expected_end", None),
    ("job_name", None),
    ("nozzle_temperature", Some("°C")),
    ("bed_temperature", Some("°C")),
    ("needs_clearing", None),
];
fn id(text: &str) -> String {
    use std::fmt::Write as _;
    let mut result = String::new();
    for byte in text.bytes() {
        let _ = write!(result, "{byte:02x}");
    }
    result
}
fn set(object: &mut Value, key: &str, value: Value) {
    if let Some(fields) = object.as_object_mut() {
        fields.insert(key.to_owned(), value);
    }
}
fn messages(config: &Config, snapshot: &Snapshot) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let base = &config.topic_prefix;
    out.insert(format!("{base}/availability"), "online".into());
    out.insert(
        format!("{base}/queue_length"),
        snapshot.queue_length.to_string(),
    );
    out.insert(
        format!("{base}/last_ended"),
        snapshot.last_ended.to_string(),
    );
    if config.discovery {
        for field in ["queue_length", "last_ended"] {
            let unique = format!("{base}_{field}");
            let mut discovery = json!({"name": field, "unique_id": unique, "state_topic": format!("{base}/{field}"), "availability_topic": format!("{base}/availability"), "device": {"identifiers": [base], "name": "Dutchman Print farm"}});
            if field == "last_ended" {
                set(
                    &mut discovery,
                    "value_template",
                    json!("{{ value_json.outcome | default('unknown') }}"),
                );
            }
            out.insert(
                format!("homeassistant/sensor/{unique}/config"),
                discovery.to_string(),
            );
        }
    }
    for reading in snapshot.printers.iter().take(64) {
        let printer = &reading.printer;
        if printer.id.len() > 256 || printer.name.len() > 256 {
            continue;
        }
        let key = id(&printer.id);
        let mut value = json!({"state": printer.state, "detail": printer.detail, "progress": printer.progress.map(|p| p * 100.0), "seconds_left": printer.seconds_left, "job_name": printer.job_name.as_deref().and_then(|name| name.rsplit(['/', '\\']).next()), "nozzle_temperature": printer.nozzle_temperature, "bed_temperature": printer.bed_temperature, "needs_clearing": printer.needs_clearing});
        // A retained estimate must not move forward while the printer is unreadable.
        if let Some(at) = reading.unix_seconds.and_then(timestamp) {
            set(&mut value, "last_read_at", json!(at));
        }
        let expected_end = printer
            .seconds_left
            .and_then(|s| reading.unix_seconds?.checked_add(s))
            .and_then(timestamp)
            .map_or(Value::Null, Value::from);
        let availability = format!("{base}/printer/{key}/availability");
        out.insert(
            availability.clone(),
            if reading.available() {
                "online"
            } else {
                "offline"
            }
            .into(),
        );
        set(&mut value, "expected_end", expected_end);
        let topic = format!("{base}/printer/{key}/status");
        let payload = value.to_string();
        if payload.len() > 32768 {
            continue;
        }
        out.insert(topic.clone(), payload);
        if config.discovery {
            for (field, unit) in FIELDS {
                let unique = format!("{base}_{key}_{field}");
                let mut discovery = json!({"name": field, "unique_id": unique, "state_topic": topic, "value_template": format!("{{{{ value_json.{field} }}}}"), "availability": [{"topic": format!("{base}/availability")}, {"topic": availability}], "availability_mode": "all", "device": {"identifiers": [format!("{base}_{key}")], "name": printer.name, "manufacturer": "Dutchman Print"}});
                if matches!(*field, "expected_end" | "last_read_at") {
                    set(&mut discovery, "device_class", json!("timestamp"));
                }
                if let Some(unit) = unit {
                    set(&mut discovery, "unit_of_measurement", json!(unit));
                }
                out.insert(
                    format!("homeassistant/sensor/{unique}/config"),
                    discovery.to_string(),
                );
            }
        }
    }
    out
}

fn current_messages(
    config: &Config,
    snapshot: &Snapshot,
    previous: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut current = messages(config, snapshot);
    let discovery_prefix = format!("homeassistant/sensor/{}_", config.topic_prefix);
    let printer_prefix = format!("{}/printer/", config.topic_prefix);
    for topic in previous.keys() {
        let retired = if topic.starts_with(&printer_prefix) && topic.ends_with("/availability") {
            Some(topic.clone())
        } else {
            topic
                .strip_prefix(&discovery_prefix)
                .and_then(|t| t.strip_suffix("_state/config"))
                .filter(|key| key.len() <= 512 && key.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|key| format!("{printer_prefix}{key}/availability"))
        };
        if let Some(topic) = retired {
            current.entry(topic).or_insert_with(|| "offline".into());
        }
    }
    current
}

/// A single latest-value slot; the broker never backpressures a caller.
pub fn start(config: Config) -> watch::Sender<Snapshot> {
    start_saved(config, None)
}
pub(crate) fn start_saved(config: Config, manifest: Option<PathBuf>) -> watch::Sender<Snapshot> {
    spawn(config, manifest).0
}
fn spawn(
    config: Config,
    manifest: Option<PathBuf>,
) -> (watch::Sender<Snapshot>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = watch::channel(Snapshot::default());
    let task = tokio::spawn(async move {
        if rx.changed().await.is_err() {
            return;
        }
        let saved = manifest.clone();
        let owned_prefix = config.topic_prefix.clone();
        let loaded = tokio::task::spawn_blocking(move || load_manifest(saved, &owned_prefix)).await;
        let (mut previous, writable) = loaded.unwrap_or_default();
        let mut delay = 1;
        while rx.has_changed().is_ok() {
            // File reads and TLS setup never run on an action's executor thread.
            let copy = config.clone();
            let options = tokio::task::spawn_blocking(move || copy.options(false)).await;
            let Ok(Ok(options)) = options else {
                log_line!("Cannot configure MQTT. Check [mqtt] and its secret and CA files; printer controls remain available.");
                return;
            };
            let (client, mut events) = AsyncClient::new(options, 8);
            let mut tick = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(2),
                Duration::from_secs(2),
            );
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut connected = false;
            loop {
                tokio::select! {
                    changed = rx.changed() => { if changed.is_err() { return; } }
                    event = events.poll() => match event {
                        Ok(Event::Incoming(Incoming::ConnAck(_))) => { connected = true; delay = 1; for payload in previous.values_mut() { *payload = String::new(); } }
                        Ok(_) => {} // Inbound publications are deliberately discarded.
                        Err(_) => break,
                    },
                    _ = tick.tick(), if connected => {
                        let current = current_messages(&config, &rx.borrow_and_update(), &previous);
                        let mut pending = Vec::new();
                        for (topic, payload) in &current { if previous.get(topic) != Some(payload) { pending.push((topic.clone(), payload.clone())); } }
                        for topic in previous.keys() { if !current.contains_key(topic) { pending.push((topic.clone(), String::new())); } }
                        // Publish and poll concurrently: a full client queue cannot stall the event loop.
                        let expected_acks = pending.len();
                        let mut acknowledgements = 0;
                        let sending = async {
                            for (topic, payload) in pending { client.publish(topic, QoS::AtLeastOnce, true, payload).await.map_err(|_| ())?; }
                            Ok::<_, ()>(())
                        };
                        tokio::pin!(sending);
                        let deadline = tokio::time::sleep(Duration::from_secs(10));
                        tokio::pin!(deadline);
                        let sent = loop { tokio::select! {
                            changed = rx.changed() => { if changed.is_err() { return; } },
                            result = &mut sending => break result.is_ok(),
                            event = events.poll() => { match event { Ok(Event::Incoming(Incoming::PubAck(_))) => acknowledgements += 1, Err(_) => break false, _ => {} } },
                            _ = &mut deadline => break false,
                        }};
                        if !sent { break; }
                        while acknowledgements < expected_acks {
                            tokio::select! {
                                changed = rx.changed() => { if changed.is_err() { return; } },
                                event = events.poll() => match event { Ok(Event::Incoming(Incoming::PubAck(_))) => acknowledgements += 1, Err(_) => break, _ => {} },
                                _ = &mut deadline => break,
                            }
                        }
                        if acknowledgements != expected_acks { break; }
                        if writable && previous.keys().filter(|t| t.starts_with("homeassistant/")).ne(current.keys().filter(|t| t.starts_with("homeassistant/"))) {
                            let saved = manifest.clone();
                            let topics: Vec<_> = current.keys().filter(|t| t.starts_with("homeassistant/")).cloned().collect();
                            let _ = tokio::task::spawn_blocking(move || save_manifest(saved, topics)).await;
                        }
                        previous = current;
                        tick.reset();
                    }
                }
            }
            tokio::select! {
                _ = async { while rx.changed().await.is_ok() {} } => return,
                _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
            }
            delay = (delay * 2).min(60);
        }
    });
    (tx, task)
}

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
}
#[derive(clap::Subcommand)]
pub enum Command {
    Check,
}
/// Round-trip QoS 1 acknowledgements, with a whole-operation deadline.
pub async fn check(config: Config) -> Result<(), String> {
    let options = tokio::task::spawn_blocking(move || config.options(true))
        .await
        .map_err(|_| "Cannot configure MQTT. Check [mqtt].")??;
    let topic = format!("{}/check", options.client_id().trim_end_matches("_check"));
    let (client, mut events) = AsyncClient::new(options, 4);
    let run = async {
        let mut stage = 0;
        loop {
            match events.poll().await.map_err(|_| "MQTT connection failed. Check broker availability, credentials, TLS CA and publish permissions.")? {
                Event::Incoming(Incoming::ConnAck(_)) => { client.publish(&topic, QoS::AtLeastOnce, true, "test").await.map_err(|_| "Cannot queue MQTT check. Try again.")?; }
                Event::Incoming(Incoming::PubAck(_)) => {
                    if stage == 0 { stage = 1; client.publish(&topic, QoS::AtLeastOnce, true, Vec::new()).await.map_err(|_| "Cannot remove MQTT check value. Clear the check topic at the broker.")?; }
                    else { return Ok(()); }
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .map_err(|_| {
            "MQTT check timed out. Check the broker; clear its retained check topic if necessary."
                .to_owned()
        })?
}

pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() <= 1 << 20
        && serde_json::from_slice::<Vec<String>>(bytes)
            .is_ok_and(|topics| topics.len() <= 1024 && topics.iter().all(|t| t.len() <= 1024))
}

fn load_manifest(path: Option<PathBuf>, prefix: &str) -> (BTreeMap<String, String>, bool) {
    let Some(path) = path else {
        return (BTreeMap::new(), true);
    };
    let parsed = match read(&path, 1 << 20) {
        Ok(bytes) => serde_json::from_slice::<Vec<String>>(&bytes)
            .ok()
            .filter(|topics| topics.len() <= 1024),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    };
    let Some(parsed) = parsed else {
        // Hard-link creation never overwrites a previous backup. Keep the original until
        // a later private save replaces it; both names still refer to the damaged bytes.
        let kept = (0..100).any(|n| {
            let backup = path.with_extension(format!("damaged-{n}.json"));
            std::fs::hard_link(&path, backup).is_ok()
        });
        if kept {
            log_line!("Cannot read mqtt-discovery.json. Kept a damaged copy beside it; check retained discovery topics at the broker.");
        } else {
            log_line!("Cannot read mqtt-discovery.json or keep a damaged copy. The original will not be replaced; check the private data folder and retained discovery topics at the broker.");
        }
        return (BTreeMap::new(), kept);
    };
    (
        parsed
            .into_iter()
            .filter(|t| {
                t.len() <= 1024
                    && t.starts_with(&format!("homeassistant/sensor/{prefix}_"))
                    && t.ends_with("/config")
                    && !t.contains(['#', '+'])
            })
            .map(|t| (t, String::new()))
            .collect(),
        true,
    )
}
fn save_manifest(path: Option<PathBuf>, topics: Vec<String>) {
    let Some(path) = path else {
        return;
    };
    let Ok(text) = serde_json::to_string(&topics) else {
        return;
    };
    let temporary = path.with_extension("pending");
    if let Ok(pending) = crate::private_write::Pending::create(&temporary, &text) {
        let _ = pending.rename(&path);
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
fn history_counts() -> &'static std::sync::Mutex<BTreeMap<PathBuf, usize>> {
    static COUNTS: std::sync::OnceLock<std::sync::Mutex<BTreeMap<PathBuf, usize>>> =
        std::sync::OnceLock::new();
    COUNTS.get_or_init(Default::default)
}
#[cfg(test)]
pub(crate) fn count_history_read(root: &std::path::Path) {
    *history_counts()
        .lock()
        .unwrap()
        .entry(root.to_owned())
        .or_default() += 1;
}
#[cfg(test)]
pub(crate) fn history_read_count(root: &std::path::Path) -> usize {
    history_counts()
        .lock()
        .unwrap()
        .get(root)
        .copied()
        .unwrap_or_default()
}
