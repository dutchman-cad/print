//! Named, bounded service access. Credentials are loaded once, never on a control request.
pub mod audit;
pub mod cli;
mod password;
mod policy;
use dutchman_serve::hardening;
pub use policy::{allows, Requirement, ROUTES};
use serde::Deserialize;
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const REFUSAL: &str =
    "Nothing was sent. This login may not do that; ask the person who runs Print for access.";
const MAX_ENTRIES: usize = 64;
#[derive(Clone, Copy, Debug, Deserialize, clap::ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    View,
    Queue,
    Operate,
}
impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Queue => "queue",
            Self::Operate => "operate",
        }
    }
}
#[derive(Clone, Deserialize)]
pub struct Entry {
    pub name: String,
    pub role: Role,
    pub password_file: Option<PathBuf>,
    pub password_hash: Option<String>,
    pub printers: Option<Vec<String>>,
}
#[derive(Clone)]
pub struct Principal {
    pub name: Option<String>,
    pub role: Role,
    pub printers: Option<Vec<String>>,
    pub view_may_stop: bool,
}
impl Principal {
    pub fn permits(&self, printer: &str) -> bool {
        self.printers
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == printer))
    }
    pub fn unrestricted() -> Self {
        Self {
            name: None,
            role: Role::Operate,
            printers: None,
            view_may_stop: false,
        }
    }
}
struct Login {
    principal: Principal,
    hash: String,
    verified: Mutex<Option<[u8; 32]>>,
}
type Failures = HashMap<IpAddr, VecDeque<Instant>>;
#[derive(Clone, Default)]
pub struct Access {
    entries: Arc<Vec<Login>>,
    failures: Arc<Mutex<Failures>>,
}
impl Access {
    pub fn configured(&self) -> bool {
        !self.entries.is_empty()
    }
    pub fn load(config: &crate::config::Config, path: &Path) -> Result<Self, String> {
        if config.access.len() > MAX_ENTRIES {
            return Err("Use at most 64 access entries.".into());
        }
        let mut entries = Vec::new();
        for entry in &config.access {
            let (hash, known) = match (&entry.password_file, &entry.password_hash) {
                (Some(file), None) => {
                    let secret = password::read(&path.parent().unwrap_or(Path::new(".")).join(file))?;
                    let hash = password::hash(&secret)?;
                    let token = password::token(&hash, &secret);
                    (hash, Some(token))
                },
                (None, Some(hash)) => { password::validate(hash)?; (hash.clone(), None) },
                _ => return Err("Set one access password_file or password_hash. Restart after correcting the config.".into()),
            };
            entries.push(Login {
                principal: Principal {
                    name: Some(entry.name.clone()),
                    role: entry.role,
                    printers: entry.printers.clone(),
                    view_may_stop: config.server.view_may_stop,
                },
                hash,
                verified: Mutex::new(known),
            });
        }
        Ok(Self {
            entries: Arc::new(entries),
            ..Self::default()
        })
    }
    fn named(&self, user: &str) -> Option<&Login> {
        self.entries.iter().find(|entry| {
            hardening::same(
                user.as_bytes(),
                entry
                    .principal
                    .name
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes(),
            )
        })
    }
    /// A previously checked password has a fixed-size, salted in-memory verifier. It
    /// needs no blocking worker, so a signed-in Stop bypasses queued password work.
    pub(crate) fn cached(&self, user: &str, password: &str) -> Option<Principal> {
        if password.is_empty() || password.len() > 1024 {
            return None;
        }
        let entry = self.named(user)?;
        let digest = password::token(&entry.hash, password);
        entry
            .verified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|known| hardening::same(known.as_slice(), digest.as_slice()))
            .map(|_| entry.principal.clone())
    }
    pub fn authenticate(&self, user: &str, password: &str) -> Option<Principal> {
        if let Some(principal) = self.cached(user, password) {
            return Some(principal);
        }
        let entry = self.named(user)?;
        if !password::verify(&entry.hash, password) {
            return None;
        }
        *entry
            .verified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(password::token(&entry.hash, password));
        Some(entry.principal.clone())
    }
    /// Delay only failed attempts. A correct credential, including Stop, never enters this path.
    pub fn failed(&self, address: Option<IpAddr>, now: Instant) -> bool {
        let Some(address) = address else { return false };
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failures.retain(|_, attempts| {
            attempts
                .back()
                .is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(60))
        });
        if failures.len() >= 4096 && !failures.contains_key(&address) {
            return true;
        }
        let attempts = failures.entry(address).or_default();
        attempts.retain(|at| now.saturating_duration_since(*at) < Duration::from_secs(60));
        if attempts.len() == 10 {
            attempts.pop_front();
        }
        attempts.push_back(now);
        attempts.len() >= 10
    }
    pub fn signed_in(&self, address: Option<IpAddr>) {
        if let Some(ip) = address {
            self.failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&ip);
        }
    }
}
/// Validate without quoting TOML values, which can contain a password.
pub(crate) fn diagnose(text: &str) -> Result<(), String> {
    if !text.contains("access") && !text.contains("view_may_stop") {
        return Ok(());
    }
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        let line = error
            .span()
            .and_then(|span| text.get(..span.start))
            .map_or(1, |prefix| {
                prefix.bytes().filter(|byte| *byte == b'\n').count() + 1
            });
        format!(
            "Cannot read config at line {line}, field access or TOML syntax. Check docs/print.md."
        )
    })?;
    if table
        .get("server")
        .and_then(|v| v.get("view_may_stop"))
        .is_some_and(|v| v.as_bool().is_none())
    {
        return Err(
            "Cannot read config, field server.view_may_stop. Use true or false in docs/print.md."
                .into(),
        );
    }
    let Some(value) = table.get("access") else {
        return Ok(());
    };
    let line = text
        .lines()
        .position(|line| line.trim() == "[[access]]")
        .map_or(1, |n| n + 1);
    let bad = |field: &str| {
        format!("Cannot read config at line {line}, field access.{field}. Check Who may do what in docs/print.md.")
    };
    let entries = value.as_array().ok_or_else(|| bad("entries"))?;
    if entries.is_empty() || entries.len() > MAX_ENTRIES {
        return Err(bad("entries"));
    }
    let mut names = std::collections::HashSet::new();
    for (index, value) in entries.iter().enumerate() {
        let line = text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.trim() == "[[access]]")
            .nth(index)
            .map_or(line, |(n, _)| n + 1);
        let bad = |field: &str| {
            format!("Cannot read config at line {line}, field access.{field}. Check Who may do what in docs/print.md.")
        };
        for field in ["name", "role"] {
            if value.get(field).and_then(toml::Value::as_str).is_none() {
                return Err(bad(field));
            }
        }
        if !value
            .get("role")
            .and_then(toml::Value::as_str)
            .is_some_and(|role| matches!(role, "view" | "queue" | "operate"))
        {
            return Err(bad("role"));
        }
        for field in ["password_file", "password_hash"] {
            if value.get(field).is_some_and(|value| {
                value.as_str().is_none_or(|text| {
                    text.is_empty() || text.len() > 4096 || text.chars().any(char::is_control)
                })
            }) {
                return Err(bad(field));
            }
        }
        if value
            .get("printers")
            .is_some_and(|value| value.as_array().is_none())
        {
            return Err(bad("printers"));
        }
        let entry: Entry = value.clone().try_into().map_err(|_| bad("entry"))?;
        if entry.name.is_empty()
            || entry.name.len() > 64
            || !entry
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !names.insert(entry.name)
        {
            return Err(bad("name"));
        }
        if entry.password_file.is_some() == entry.password_hash.is_some() {
            return Err(bad("password_file/password_hash"));
        }
        if entry
            .password_hash
            .as_ref()
            .is_some_and(|hash| password::validate(hash).is_err())
        {
            return Err(bad("password_hash"));
        }
        if let Some(ids) = entry.printers {
            let configured = table.get("printers").and_then(toml::Value::as_array);
            if ids.is_empty()
                || ids.len() > 64
                || ids.iter().any(|id| {
                    !configured.is_some_and(|printers| {
                        printers
                            .iter()
                            .any(|p| p.get("id").and_then(toml::Value::as_str) == Some(id))
                    })
                })
            {
                return Err(bad("printers"));
            }
        }
    }
    Ok(())
}

tokio::task_local! { pub(crate) static CURRENT: Principal; }
pub(crate) fn visible(printer: &str) -> bool {
    CURRENT
        .try_with(|principal| principal.permits(printer))
        .unwrap_or(true)
}
pub(crate) fn requirement(method: &str, path: &str) -> Option<Requirement> {
    policy::route(method, path)
}

#[cfg(test)]
mod tests;
