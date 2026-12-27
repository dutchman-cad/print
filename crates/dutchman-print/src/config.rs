//! Printer settings. Secrets are never serializable or included in diagnostics.

use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;

const CONFIG_FILE: &str = "config.toml";
pub(crate) const MAX_CONFIG_BYTES: u64 = 1 << 20;
pub const MAX_PRINTERS: usize = 64;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub cost: Option<crate::cost::Prices>,

    #[serde(default)]
    pub history: crate::kept_files::Config,
    #[serde(default)]
    pub access: Vec<crate::access::Entry>,
    pub backend: Backend,
    #[serde(default)]
    pub folders: Vec<crate::inbox::Folder>,
    pub slicer: Option<crate::slicer::Config>,
    #[serde(default)]
    pub slicers: BTreeMap<String, crate::slicer::Config>,
    #[serde(default)]
    pub printers: Vec<Printer>,
    pub mqtt: Option<crate::mqtt_status::Config>,
    #[serde(default)]
    pub messages: Vec<crate::messages::Config>,
    pub notify: Option<crate::notify::Config>,
    #[serde(default)]
    pub slicer_upload: crate::slicer_upload::Section,
    #[serde(default)]
    pub server: Server,
    #[serde(default)]
    pub projects: Projects,
}

/// Settings for the projects of the service.
#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Projects {
    /// The only folder the service reads project files from. Without it, the service adds
    /// no projects: a request names a file by its path, and must not reach other files.
    pub folder: Option<std::path::PathBuf>,
}

/// Settings for `serve`.
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub view_may_stop: bool,
    /// Show the read-only farm page in a browser.
    pub farm_page: bool,
    /// Expose Prometheus metrics with the API access policy.
    pub metrics: bool,
}
impl Default for Server {
    fn default() -> Self {
        Self {
            farm_page: true,
            metrics: false,
            view_may_stop: false,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub kind: String,
    #[serde(default)]
    pub slice: bool,
}

/// Every printer kind the printers backend accepts. A kind missing here is refused, so
/// every backend is listed and covered by the bed-check test in printers.rs.
pub(crate) const PRINTER_KINDS: &[&str] = &[
    "prusalink",
    "octoprint",
    "moonraker",
    "snapmaker-u1",
    "snapmaker-2",
    "snapmaker-j1",
    "duet",
    "duet-sbc",
    "repetier",
    "bambu",
    "elegoo-sdcp",
];

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Printer {
    pub average_watts: Option<crate::cost::Price>,
    pub per_hour: Option<crate::cost::Price>,
    pub kind: Option<String>,
    pub slicer: Option<String>,
    pub url: Option<String>,
    pub camera_url: Option<String>,
    pub camera_user: Option<String>,
    pub camera_password: Option<String>,
    #[serde(default)]
    pub camera_rotate: u16,
    /// HTTP or HTTPS CONNECT proxy for printer endpoints (an HTTP proxy needs an HTTPS printer URL, except for PrusaLink). May contain Basic credentials.
    pub proxy: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub ftps_port: Option<u16>,
    #[serde(default)]
    pub lan_control: bool,
    #[serde(default)]
    pub resume_commissioned: bool,
    #[serde(default)]
    pub start_profile: crate::bambu::StartProfile,
    #[serde(default)]
    pub ams_mapping: BTreeMap<String, u8>,
    pub serial: Option<String>,
    pub access_code: Option<String>,
    pub ca_file: Option<PathBuf>,
    pub cert_sha256: Option<String>,
    pub api_key: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Commissioned nozzle size for printers that do not report one (PrusaLink, Duet, Repetier-Server).
    pub nozzle_diameter: Option<f64>,
    #[serde(default)]
    pub file_setup: crate::inspect::compatibility::Setup,
    /// Width, depth, and height that the printer can print, in mm. Sliced files are compared with it.
    pub build_volume: Option<Vec<f64>>,
    /// The lowest X and Y of the bed, when that is not 0, 0: negative halves for a centered origin.
    pub build_volume_origin: Option<Vec<f64>>,
    /// Rectangles excluded from automatic plate placement, in bed coordinates (mm).
    #[serde(default)]
    pub keep_out: Vec<[f64; 4]>,
    /// The person's word that printers with the same name here have the same firmware and settings,
    /// for printers that do not report all of them: every kind but Moonraker.
    pub setup: Option<String>,
    /// The build plate on the printer, as sliced files name it, such as `Textured PEI Plate`.
    pub plate_type: Option<String>,
    /// The kind of nozzle fitted, such as `brass`, for printers that do not report it.
    pub nozzle_type: Option<String>,
    /// PrusaLink storage path component, selected from the live storage list.
    pub storage: Option<String>,
    /// Repetier-Server printer slug; one server can host several printers.
    pub slug: Option<String>,
    /// Elegoo SDCP protocol profile: `centauri` or `resin`.
    pub profile: Option<String>,
    /// Elegoo SDCP MainboardID; reports from another mainboard are refused.
    pub mainboard_id: Option<String>,
    pub id: String,
    pub name: String,
    pub model: String,
    /// Other names that sliced files give this machine, such as `MINI`, besides `model`.
    #[serde(default)]
    pub sliced_for: Vec<String>,
    pub printer_profile: Option<String>,
    pub print_profile: Option<String>,
    pub filament_profile: Option<String>,
    /// Simulated backend only: the printer is unreachable.
    #[serde(default)]
    pub offline: bool,
    /// Simulated backend only: report `error` or `attention`.
    pub fault: Option<String>,
    /// Simulated backend only: report printing a job Print did not start.
    pub external_job: Option<String>,
    /// Simulated backend only: a started job ends as failed after this many seconds.
    pub fail_after_seconds: Option<u64>,
    /// Simulated backend only: pause has an uncertain outcome; Stop remains available.
    #[serde(default)]
    pub pause_uncertain: bool,
    /// Simulated backend only: these controls are refused before anything is sent.
    #[serde(default)]
    pub unsent_controls: Vec<String>,
    /// Simulated backend only: these controls fail with an uncertain outcome.
    #[serde(default)]
    pub uncertain_controls: Vec<String>,
    /// Simulated backend only: a sensor reports a clear bed, so no acknowledgement is needed.
    #[serde(default)]
    pub bed_sensor: bool,
}

/// Shortest configured credential that a printer reply is checked for.
const MIN_PRIVATE_LEN: usize = 8;

impl Printer {
    /// Refuse credential-bearing telemetry before it can become a public report or history.
    pub(crate) fn private_reply(
        &self,
        reply: serde_json::Value,
    ) -> Result<serde_json::Value, crate::backend::Error> {
        self.private_reply_with(reply, None)
    }
    pub(crate) fn private_reply_with(
        &self,
        reply: serde_json::Value,
        extra: Option<&str>,
    ) -> Result<serde_json::Value, crate::backend::Error> {
        // The username is not secret (PrusaLink's default is a common word), and a short value
        // would match unrelated text and make a working printer look unavailable.
        let secrets = [
            &self.api_key,
            &self.password,
            &self.access_code,
            &self.camera_user,
            &self.camera_password,
            &self.camera_url,
        ];
        let mut pending = vec![&reply];
        while let Some(value) = pending.pop() {
            match value {
                serde_json::Value::String(text) => {
                    if secrets
                        .iter()
                        .filter_map(|s| s.as_deref())
                        .chain(extra)
                        .any(|s| s.len() >= MIN_PRIVATE_LEN && text.contains(s))
                    {
                        return Err(crate::backend::Error::Unavailable);
                    }
                }
                serde_json::Value::Array(values) => pending.extend(values),
                serde_json::Value::Object(values) => {
                    if values.keys().any(|text| {
                        secrets
                            .iter()
                            .filter_map(|s| s.as_deref())
                            .chain(extra)
                            .any(|s| s.len() >= MIN_PRIVATE_LEN && text.contains(s))
                    }) {
                        return Err(crate::backend::Error::Unavailable);
                    }
                    pending.extend(values.values());
                }
                _ => {}
            }
        }
        Ok(reply)
    }

    fn has_scenario(&self) -> bool {
        self.offline
            || self.fault.is_some()
            || self.external_job.is_some()
            || self.fail_after_seconds.is_some()
            || self.bed_sensor
            || self.pause_uncertain
            || !self.unsent_controls.is_empty()
            || !self.uncertain_controls.is_empty()
    }

    fn validate_scenario(&self) -> Result<(), String> {
        if !self.has_scenario() {
            return Ok(());
        }
        if let Some(fault) = &self.fault {
            if !matches!(fault.as_str(), "error" | "attention") {
                return Err(format!(
                    "Printer {} sets an unsupported fault. Use \"error\" or \"attention\".",
                    self.id
                ));
            }
        }
        if let Some(name) = &self.external_job {
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err(format!(
                    "Printer {} needs a plain external_job name of at most 256 bytes.",
                    self.id
                ));
            }
        }
        if self
            .fail_after_seconds
            .is_some_and(|s| s == 0 || s > 31_536_000)
        {
            return Err(format!(
                "Printer {} sets fail_after_seconds outside 1 to 31536000. Choose a value in that range.",
                self.id
            ));
        }
        for (key, list) in [
            ("unsent_controls", &self.unsent_controls),
            ("uncertain_controls", &self.uncertain_controls),
        ] {
            if list.len() > 5
                || list.iter().any(|c| {
                    !matches!(c.as_str(), "start" | "pause" | "resume" | "cancel" | "stop")
                })
            {
                return Err(format!(
                    "Printer {} sets an unsupported {key} list. Use only start, pause, resume, cancel, and stop.",
                    self.id
                ));
            }
        }
        if self
            .unsent_controls
            .iter()
            .any(|c| self.uncertain_controls.contains(c))
        {
            return Err(format!(
                "Printer {} lists a control in both unsent_controls and uncertain_controls. Choose one.",
                self.id
            ));
        }
        if u8::from(self.offline)
            + u8::from(self.fault.is_some())
            + u8::from(self.external_job.is_some())
            > 1
        {
            return Err(format!(
                "Printer {} sets more than one of offline, fault, and external_job. Choose one.",
                self.id
            ));
        }
        Ok(())
    }
}

/// A bounded, value-free diagnostic pass before typed deserialization.
fn diagnose_printers(text: &str) -> Result<(), String> {
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err("Config exceeds 1 MiB. Use at most 64 printers.".into());
    }
    // Parsing a toml::Value reads a single value, not a whole file.
    let Ok(value) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    if let Some(server) = value.get("server") {
        if server.clone().try_into::<Server>().is_err() {
            return Err("The [server] table takes only farm_page and metrics, each true or false. See docs/print.md.".into());
        }
    }
    if let Some(projects) = value.get("projects") {
        let folder = projects.clone().try_into::<Projects>().map(|p| p.folder);
        if !folder.is_ok_and(|folder| folder.is_none_or(|path| path.is_absolute())) {
            return Err("The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md.".into());
        }
    }
    let Some(printers) = value.get("printers").and_then(toml::Value::as_array) else {
        return Ok(());
    };
    if printers.len() > MAX_PRINTERS {
        return Err("Use at most 64 printers in the config.".into());
    }
    // Simulated printers ignore kind, host and port, so only real ones are checked for them.
    let connects = value
        .get("backend")
        .and_then(|backend| backend.get("kind"))
        .and_then(toml::Value::as_str)
        == Some("printers");
    let mut ids = HashSet::new();
    for (index, value) in printers.iter().enumerate() {
        let label = value
            .get("id")
            .and_then(toml::Value::as_str)
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 64
                    && ![
                        "api_key",
                        "password",
                        "access_code",
                        "proxy",
                        "url",
                        "host",
                        "camera_url",
                        "camera_user",
                        "camera_password",
                    ]
                    .iter()
                    .filter_map(|field| value.get(*field).and_then(toml::Value::as_str))
                    .any(|private| !private.is_empty() && id.contains(private))
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
            .map(|id| format!("Printer {id}"))
            .unwrap_or_else(|| format!("Printer entry {}", index + 1));
        let Some(table) = value.as_table() else {
            return Err(format!(
                "{label}: printers must contain tables. Use [[printers]]."
            ));
        };
        for field in ["id", "name", "model"] {
            if !table.contains_key(field) {
                return Err(format!(
                    "{label}: missing {field}. Add {field} as a string."
                ));
            }
        }
        // Probe each field against the actual schema, with valid required defaults.
        for (field, value) in table {
            let mut probe = toml::map::Map::new();
            for required in ["id", "name", "model"] {
                probe.insert(required.into(), toml::Value::String("diagnostic".into()));
            }
            probe.insert(field.clone(), value.clone());
            if let Err(error) = toml::Value::Table(probe).try_into::<Printer>() {
                if error.message().starts_with("unknown field") && field != "start_profile" {
                    // Unknown keys can contain arbitrary private text too.
                    // A setting name is shown so the person can find it; any private
                    // value reused as a name is redacted when the error leaves parsing.
                    let field = if field.len() <= 64
                        && field.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    {
                        field.as_str()
                    } else {
                        "(unrecognized)"
                    };
                    return Err(format!(
                        "{label}: unknown field {field}. Remove this setting; see docs/print.md."
                    ));
                }
                let fix = if matches!(field.as_str(), "port" | "ftps_port") {
                    "Use an integer between 1 and 65535."
                } else {
                    match field.as_str() {
                        "lan_control" | "resume_commissioned" | "offline" | "bed_sensor" => {
                            "Use true or false."
                        }
                        "camera_rotate" => "Use 0, 90, 180, or 270.",
                        "fail_after_seconds" => "Use a positive integer.",
                        "unsent_controls" | "uncertain_controls" => {
                            "Use a list of control names: start, pause, resume, cancel, stop."
                        }
                        "nozzle_diameter" => "Use a positive number in millimeters.",
                        "build_volume" => {
                            "Use the width, depth, and height in mm, such as [250, 210, 220]."
                        }
                        "keep_out" => "Use rectangles [[x0, y0, x1, y1]] in millimeters.",
                        "build_volume_origin" => {
                            "Use the lowest X and Y of the bed in mm, such as [-125, -125]."
                        }
                        "ams_mapping" => "Use a table of integer tray numbers.",
                        "sliced_for" => "Use a list of printer model names, such as [\"MINI\", \"MINIIS\"].",
                        "start_profile" => "Use a table with the documented start_profile fields and types in docs/print.md.",
                        _ => "Use a string.",
                    }
                };
                return Err(format!("{label}: {field} has the wrong type. {fix}"));
            }
        }
        if let Some(id) = table.get("id").and_then(toml::Value::as_str) {
            if !ids.insert(id) {
                return Err(format!(
                    "{label}: duplicate id. Give each printer a unique id."
                ));
            }
        }
        if !connects {
            continue;
        }
        let kind = table.get("kind").and_then(toml::Value::as_str);
        for field in ["port", "ftps_port"] {
            // HTTP kinds use the port in url and ignore these settings.
            let used = kind == Some("bambu")
                || (field == "port"
                    && matches!(kind, Some("elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1")));
            if used && table.get(field).and_then(toml::Value::as_integer) == Some(0) {
                return Err(format!(
                    "{label}: {field} cannot be 0. Use an integer between 1 and 65535."
                ));
            }
        }
        if kind.is_none_or(|kind| !PRINTER_KINDS.contains(&kind)) {
            return Err(format!(
                "{label}: kind is missing or not supported yet. Set kind to one of: {}.",
                PRINTER_KINDS.join(", ")
            ));
        }
        if let Some(host) = table.get("host").and_then(toml::Value::as_str) {
            // Accept exactly what each kind's own check accepts.
            let accepted = match kind {
                Some("bambu") => {
                    !host.is_empty()
                        && host.len() <= 253
                        && !host.chars().any(|c| {
                            c.is_control()
                                || c.is_whitespace()
                                || matches!(c, '/' | '@' | '#' | '?')
                        })
                        && (!host.contains(':') || host.parse::<std::net::IpAddr>().is_ok())
                }
                Some("elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1") => {
                    !host.is_empty()
                        && host.len() <= 253
                        && host
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
                        && !host.starts_with(['-', '.'])
                        || host.parse::<std::net::Ipv6Addr>().is_ok()
                }
                _ => true,
            };
            if !accepted {
                return Err(format!("{label}: host is not a hostname or IP address. Set it without a scheme, path, or port."));
            }
        }
    }
    Ok(())
}

// Error text must not repeat private values, even when reused as IDs or field names.
pub(crate) fn private_diagnostic(text: &str, mut message: String) -> String {
    fn collect(value: &toml::Value, secrets: &mut Vec<String>) {
        match value {
            toml::Value::Table(table) => {
                for (key, value) in table {
                    if matches!(
                        key.as_str(),
                        "password_hash"
                            | "camera_url"
                            | "camera_user"
                            | "camera_password"
                            | "token"
                            | "token_file"
                            | "address"
                            | "address_file"
                            | "api_key"
                            | "password_file"
                            | "user"
                            | "password"
                            | "access_code"
                            | "cert_sha256"
                            | "proxy"
                            | "url"
                            | "host"
                            | "ca_file"
                            | "path"
                            | "datadir"
                    ) {
                        if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
                            secrets.push(value.to_owned());
                        }
                    }
                    collect(value, secrets);
                }
            }
            toml::Value::Array(values) => {
                for value in values {
                    collect(value, secrets);
                }
            }
            _ => {}
        }
    }
    if let Ok(table) = text.parse::<toml::Table>() {
        let mut secrets = Vec::new();
        crate::slicer_upload::private_strings(&table, &mut secrets);
        collect(&toml::Value::Table(table), &mut secrets);
        secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
        message = redact(message, &secrets, 6);
    }
    message
}

/// Hides `secrets`, given longest first. One shorter than `anywhere` characters is hidden only
/// as a whole word, because it would match unrelated text.
pub(crate) fn redact(mut message: String, secrets: &[String], anywhere: usize) -> String {
    for secret in secrets {
        if secret.chars().count() >= anywhere {
            message = message.replace(secret, "[redacted]");
        } else {
            // Underscores belong to setting names, Unicode letters and digits to words.
            let token_char = |ch: char| ch.is_alphanumeric() || ch == '_';
            let positions: Vec<usize> = message
                .match_indices(secret)
                .filter_map(|(start, _)| {
                    let end = start + secret.len();
                    let before = message.get(..start)?.chars().next_back();
                    let after = message.get(end..)?.chars().next();
                    (!before.is_some_and(token_char) && !after.is_some_and(token_char))
                        .then_some(start)
                })
                .collect();
            for start in positions.into_iter().rev() {
                message.replace_range(start..start + secret.len(), "[redacted]");
            }
        }
    }
    message
}

impl Config {
    /// Every configured value that output and logs must not show, in no order.
    pub(crate) fn private_values(&self) -> Vec<String> {
        let mut values = Vec::new();
        for p in &self.printers {
            for url in [&p.url, &p.proxy, &p.camera_url].into_iter().flatten() {
                values.push(url.clone());
                if let Ok(uri) = url.parse::<axum::http::Uri>() {
                    values.extend(crate::http_host(&uri).map(str::to_owned));
                    // `user:password@` in an address, as written and as sent.
                    let login = uri
                        .authority()
                        .and_then(|authority| authority.as_str().rsplit_once('@'))
                        .map(|(login, _)| login);
                    if let Some(login) = login {
                        let sent = crate::proxy::decode_credentials(login).ok();
                        for login in [Some(login.to_owned()), sent].into_iter().flatten() {
                            values.extend(login.split_once(':').map(|(_, word)| word.to_owned()));
                            values.push(login);
                        }
                    }
                }
            }
            values.extend(
                [
                    &p.host,
                    &p.serial,
                    &p.access_code,
                    &p.cert_sha256,
                    &p.api_key,
                    &p.password,
                    &p.camera_user,
                    &p.camera_password,
                    &p.mainboard_id,
                ]
                .into_iter()
                .flatten()
                .cloned(),
            );
        }
        for entry in &self.messages {
            values.push(entry.address.clone());
            values.extend(
                entry
                    .address_file
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned()),
            );
            values.extend(entry.token.iter().cloned());
            values.extend(
                entry
                    .token_file
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned()),
            );
        }
        if let Some(mqtt) = &self.mqtt {
            values.extend(
                [
                    Some(&mqtt.host),
                    mqtt.user.as_ref(),
                    mqtt.password.as_ref(),
                    Some(&mqtt.topic_prefix),
                ]
                .into_iter()
                .flatten()
                .cloned(),
            );
        }
        for message in &self.messages {
            values.push(message.address.clone());
            values.extend(message.token.iter().cloned());
        }
        values.extend(self.slicer_upload.keys.values().cloned());
        values.retain(|value| !value.is_empty());
        values
    }

    /// Reads only the selected file, refusing exposed secrets before reading its contents.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_mode(path, None)
    }

    /// Enrollment permits absent trust only for the named Bambu printer.
    pub fn load_for_fingerprint(path: &Path, printer: &str) -> Result<Self, String> {
        Self::load_mode(path, Some(printer))
    }

    fn load_mode(path: &Path, enrollment: Option<&str>) -> Result<Self, String> {
        Self::from_text(&Self::read_text(path)?, enrollment)
    }

    /// The parsed config even when `load` refuses its settings, to report on. Never use it to
    /// reach a printer or start a slicer.
    pub(crate) fn load_unvalidated(path: &Path) -> Option<Self> {
        toml::from_str(&Self::read_text(path).ok()?).ok()
    }

    fn read_text(path: &Path) -> Result<String, String> {
        let file = std::fs::File::open(path).map_err(|err| {
            format!(
                "Cannot open config {}: {err}. Check --config and file permissions.",
                crate::terminal_line(&path.display().to_string())
            )
        })?;
        let metadata = file
            .metadata()
            .map_err(|_| "Cannot check config permissions.")?;
        if !metadata.is_file() {
            return Err("Choose a config file that is a regular file.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err("Config is accessible to group or others. Run chmod 600 on the selected config file.".into());
            }
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read config file.")?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err("Config exceeds 1 MiB. Use at most 64 printers.".into());
        }
        String::from_utf8(bytes).map_err(|_| "Config must be UTF-8 TOML.".into())
    }

    /// Parses and validates config text as `load` does, after its file checks. `enrollment`
    /// names a Bambu printer that may still lack a trust decision.
    pub fn from_text(text: &str, enrollment: Option<&str>) -> Result<Self, String> {
        Self::parse_text(text, enrollment).map_err(|message| private_diagnostic(text, message))
    }

    fn parse_text(text: &str, enrollment: Option<&str>) -> Result<Self, String> {
        // Inspect fields without exposing parser diagnostics or configured values.
        crate::cost::diagnose(text)?;
        crate::access::diagnose(text)?;
        diagnose_printers(text)?;
        if let Ok(table) = text.parse::<toml::Table>() {
            crate::notify::diagnose(&table)?;
        }
        crate::slicer_upload::diagnose(text)?;
        // Parser diagnostics can quote secret values, so do not pass them on.
        let config: Self = toml::from_str(text)
            .map_err(|_| "Cannot read config TOML. Check the printer fields in docs/print.md.")?;
        config.validate_mode(enrollment)?;
        crate::slicer_upload::validate(&config)?;
        Ok(config)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        self.validate_mode(None)
    }

    fn validate_mode(&self, enrollment: Option<&str>) -> Result<(), String> {
        crate::inbox::validate(self)?;
        if self.printers.len() > MAX_PRINTERS {
            return Err("Use at most 64 printers in the config.".into());
        }
        if !matches!(self.backend.kind.as_str(), "simulated" | "printers") {
            return Err(format!(
                "Backend kind \"{}\" is not supported yet. Use simulated or printers.",
                crate::terminal_line(&self.backend.kind)
            ));
        }
        if self.slicer.is_some() && !self.slicers.is_empty() {
            return Err(
                "Use either [slicer] shorthand or [slicers.<name>] tables, not both.".into(),
            );
        }
        if self.slicers.len() > 64 {
            return Err("Use at most 64 slicers.".into());
        }
        for slicer in self.slicers.values() {
            slicer.validate()?;
        }
        if let Some(slicer) = &self.slicer {
            slicer.validate()?;
        }
        if self.backend.slice && self.slicer.is_none() && self.slicers.is_empty() {
            return Err("Set [slicers.<name>] or [slicer] when backend.slice is true.".into());
        }
        if let Some(mqtt) = &self.mqtt {
            mqtt.validate()?;
        }
        crate::messages::Config::validate_all(&self.messages)?;
        if self
            .messages
            .iter()
            .filter_map(|m| m.printer.as_ref())
            .any(|id| !self.printers.iter().any(|p| &p.id == id))
        {
            return Err("Choose a configured printer ID for messages.printer.".into());
        }
        if let Some(notify) = &self.notify {
            notify.validate()?;
        }
        let mut ids = HashSet::new();
        for printer in &self.printers {
            crate::camera::validate(printer)?;
            if printer.proxy.is_some()
                && (self.backend.kind != "printers"
                    || !matches!(
                        printer.kind.as_deref(),
                        Some(
                            "prusalink"
                                | "octoprint"
                                | "moonraker"
                                | "duet"
                                | "duet-sbc"
                                | "repetier"
                        )
                    ))
            {
                return Err("Proxy configuration is not supported yet for this printer kind. Use PrusaLink, OctoPrint, Moonraker, Duet, or Repetier-Server.".into());
            }

            if self.backend.kind == "simulated" {
                printer.validate_scenario()?;
            } else if printer.has_scenario() {
                return Err(format!(
                    "Printer {} sets a simulation scenario. Scenario settings work only with the simulated backend.",
                    printer.id
                ));
            }
            printer.file_setup.validate(printer)?;
            if self.backend.kind == "printers" {
                if !printer
                    .kind
                    .as_deref()
                    .is_some_and(|kind| PRINTER_KINDS.contains(&kind))
                {
                    return Err(unknown_kind(printer));
                }
                match printer.kind.as_deref() {
                    Some("prusalink") => {
                        crate::prusalink::validate(printer)?;
                    }
                    Some("octoprint") => crate::octoprint::validate(printer)?,
                    Some("moonraker" | "snapmaker-u1") => crate::moonraker::validate(printer)?,
                    Some("duet" | "duet-sbc") => crate::duet::validate(printer)?,
                    Some("repetier") => crate::repetier::validate(printer)?,
                    Some("elegoo-sdcp") => crate::elegoo_sdcp::validate(printer)?,
                    Some("snapmaker-2" | "snapmaker-j1") => crate::snapmaker::validate(printer)?,
                    Some("bambu") => {
                        crate::bambu::validate_enrollment(
                            printer,
                            enrollment == Some(printer.id.as_str()),
                        )?;
                    }
                    _ => return Err(unknown_kind(printer)),
                }
                if printer.storage.is_some() && printer.kind.as_deref() != Some("prusalink") {
                    return Err("Set storage only for PrusaLink printers.".into());
                }
                let repetier = printer.kind.as_deref() == Some("repetier");
                if printer.nozzle_diameter.is_some()
                    && !repetier
                    && !matches!(
                        printer.kind.as_deref(),
                        Some("duet" | "duet-sbc" | "prusalink")
                    )
                {
                    return Err(
                        "Set nozzle_diameter only for Duet, Repetier-Server, and PrusaLink printers.".into(),
                    );
                }
                if printer.slug.is_some() && !repetier {
                    return Err("Set slug only for Repetier-Server printers.".into());
                }
                let sdcp = printer.kind.as_deref() == Some("elegoo-sdcp");
                if !sdcp && (printer.profile.is_some() || printer.mainboard_id.is_some()) {
                    return Err(
                        "Set profile and mainboard_id only for Elegoo SDCP printers.".into(),
                    );
                }
                if sliceless(printer) && printer.build_volume.is_some() {
                    return Err(
                        "Set build_volume only for printers that Print sends files to.".into(),
                    );
                }
                if !sliceless(printer)
                    && !self.sliced_only(printer)
                    && self.uses_preset_names(printer)
                    && [
                        &printer.printer_profile,
                        &printer.print_profile,
                        &printer.filament_profile,
                    ]
                    .iter()
                    .any(|p| p.is_none())
                {
                    return Err(
                        "Set printer, print, and filament profiles for each printer.".into(),
                    );
                }
            }
            // Print never slices for monitoring-only kinds, so they take no slicer.
            if (self.backend.kind == "printers" || self.backend.slice)
                && !sliceless(printer)
                && !self.sliced_only(printer)
            {
                let slicer = self.slicer_for(printer)?;
                if slicer.kind == "cura"
                    && [
                        &printer.printer_profile,
                        &printer.print_profile,
                        &printer.filament_profile,
                    ]
                    .iter()
                    .any(|p| p.is_some())
                {
                    return Err(crate::slicer::CURA_NAMES.into());
                }
            }
            for name in [
                &printer.printer_profile,
                &printer.print_profile,
                &printer.filament_profile,
            ]
            .into_iter()
            .flatten()
            {
                crate::backend::validate_profile_name(name)?;
            }
            if printer.id.is_empty()
                || printer.id.len() > 64
                || !printer
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || !ids.insert(&printer.id)
            {
                return Err("Give each printer a unique id of at most 64 letters, digits, hyphens, or underscores.".into());
            }
            if printer.name.trim().is_empty()
                || printer.name.len() > 256
                || printer.name.chars().any(char::is_control)
            {
                return Err("Give each printer a plain name of at most 256 bytes.".into());
            }
            if printer.model.len() > 256 || printer.model.chars().any(char::is_control) {
                return Err("Give each printer a plain model of at most 256 bytes.".into());
            }
            crate::build_volume::Volume::of(printer)?;
            crate::plates::validate_keep_out(&printer.keep_out)?;
            if [&printer.setup, &printer.plate_type, &printer.nozzle_type]
                .into_iter()
                .flatten()
                .any(|name| {
                    name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control)
                })
            {
                return Err(
                    "Give setup, plate_type, and nozzle_type a plain name of at most 128 bytes."
                        .into(),
                );
            }
            if printer.sliced_for.len() > 16
                || printer.sliced_for.iter().any(|name| {
                    name.trim().is_empty()
                        || name.len() > crate::sliced_model::NAME
                        || name.chars().any(char::is_control)
                })
            {
                return Err("Give each printer at most 16 plain names in sliced_for, of at most 128 bytes each.".into());
            }
        }
        Ok(())
    }
    /// Whether this printer's slicer takes preset names; Cura uses its own files instead.
    /// While the choice is unresolved and could be Cura, the slicer error comes first.
    fn uses_preset_names(&self, printer: &Printer) -> bool {
        match self.slicer_for(printer) {
            Ok(slicer) => slicer.kind != "cura",
            Err(_) => {
                required_slicer(printer.kind.as_deref()).is_some()
                    || !self
                        .slicer
                        .iter()
                        .chain(self.slicers.values())
                        .any(|slicer| slicer.kind == "cura")
            }
        }
    }
    /// Whether this printer has `slicer = "none"`, so that it needs no slicer and takes only
    /// files that are already sliced. A slicer table with that name keeps its meaning.
    pub(crate) fn sliced_only(&self, printer: &Printer) -> bool {
        printer.slicer.as_deref() == Some("none") && !self.slicers.contains_key("none")
    }
    /// Resolves an explicit name or the sole compatible slicer.
    pub fn slicer_for(&self, printer: &Printer) -> Result<&crate::slicer::Config, String> {
        let kind = required_slicer(printer.kind.as_deref());
        let selected = if let Some(name) = &printer.slicer {
            self.slicers.get(name).ok_or_else(|| format!(
                "Printer {} names an unknown slicer. Add [slicers.<name>] or change its slicer name.", printer.id
            ))?
        } else {
            let mut candidates = self
                .slicer
                .iter()
                .chain(self.slicers.values())
                .filter(|s| kind.is_none_or(|k| s.kind == k));
            let first = candidates.next().ok_or_else(|| format!(
                "Printer {} needs a slicer of kind {}. Add [slicers.<name>] and select it with slicer.", printer.id, kind.unwrap_or("configured")
            ))?;
            if candidates.next().is_some() {
                return Err(format!(
                    "Printer {} has ambiguous slicer choices. Set its slicer to a configured name.",
                    printer.id
                ));
            }
            first
        };
        if kind.is_some_and(|k| selected.kind != k) {
            return Err(format!(
                "Printer {} requires {}. Choose a slicer of that kind.",
                printer.id,
                kind.unwrap_or_default()
            ));
        }
        Ok(selected)
    }
}

/// The one slicer kind that works for this printer kind; none when any does.
pub(crate) fn required_slicer(kind: Option<&str>) -> Option<&'static str> {
    match kind {
        Some("prusalink") => Some("prusaslicer"),
        Some("bambu") => Some("orcaslicer"),
        _ => None,
    }
}

/// Kinds Print never slices or sends jobs to: Elegoo SDCP and the monitoring-only Snapmaker
/// kinds.
pub(crate) fn sliceless(printer: &Printer) -> bool {
    printer.kind.as_deref() == Some("elegoo-sdcp")
        || crate::snapmaker::is_kind(printer.kind.as_deref())
}

/// The user's platform config folder; this does not read any files.
pub fn default_path() -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.map(|base| base.join("dutchman-print").join(CONFIG_FILE))
        .ok_or_else(|| "Cannot find your config folder. Set --config FILE.".into())
}

fn unknown_kind(printer: &Printer) -> String {
    format!(
        "Printer {}: kind is missing or not supported yet. Set kind to one of: {}.",
        printer.id,
        PRINTER_KINDS.join(", ")
    )
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;

#[cfg(test)]
mod boundary_tests {
    use super::*;

    #[test]
    fn config_file_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut bytes = b"[backend]\nkind = \"simulated\"\n".to_vec();
        bytes.resize(MAX_CONFIG_BYTES as usize, b' ');
        std::fs::write(&path, &bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(Config::load(&path).is_ok());
        bytes.push(b' ');
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(
            Config::load(&path).err().unwrap(),
            "Config exceeds 1 MiB. Use at most 64 printers."
        );
    }
}

#[cfg(test)]
mod reply_privacy_tests {
    use super::Printer;
    #[test]
    fn nested_credentials_and_session_keys_are_refused() {
        let mut printer = Printer::default();
        for field in [
            "api_key",
            "username",
            "password",
            "access_code",
            "session_key",
        ] {
            let secret = format!("Synthetic_{field}_{}_private", std::process::id());
            match field {
                "api_key" => printer.api_key = Some(secret.clone()),
                "username" => printer.username = Some(secret.clone()),
                "password" => printer.password = Some(secret.clone()),
                "access_code" => printer.access_code = Some(secret.clone()),
                _ => {}
            }
            for reply in [
                serde_json::json!({"file":[{"name":format!("prefix{secret}.gcode")}]}),
                serde_json::json!({secret.clone(): "value"}),
            ] {
                if field == "username" {
                    assert!(printer.private_reply(reply).is_ok());
                    continue;
                }
                let error = printer
                    .private_reply_with(reply, (field == "session_key").then_some(secret.as_str()))
                    .unwrap_err();
                assert!(!error.to_string().contains(&secret));
                assert!(!format!("{error:?}").contains(&secret));
            }
        }
        assert!(printer
            .private_reply(serde_json::json!({"filename":"cube.gcode"}))
            .is_ok());
        // A short credential is not matched inside unrelated text.
        printer.password = Some("cube".into());
        assert!(printer
            .private_reply(serde_json::json!({"filename":"cube.gcode"}))
            .is_ok());
    }
}
