use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Deserialize)]
pub struct Config {
    pub kind: String,
    #[serde(default)]
    pub address: String,
    pub address_file: Option<PathBuf>,
    #[serde(default)]
    pub preview: bool,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub quiet: Option<String>,
    #[serde(default = "hour_limit")]
    pub per_hour: u32,
    pub printer: Option<String>,
    #[serde(default = "events")]
    pub events: Vec<String>,
}
fn hour_limit() -> u32 {
    20
}
fn events() -> Vec<String> {
    ["done", "failed", "stopped", "attention", "queue_empty"]
        .map(String::from)
        .to_vec()
}
impl Config {
    pub fn validate_all(entries: &[Self]) -> Result<(), String> {
        if entries.len() > 16 {
            return Err("Use at most 16 message destinations.".into());
        }
        let mut identities = std::collections::HashSet::new();
        for entry in entries {
            if !identities.insert(entry.state_file()) {
                return Err("A message destination is listed twice. Keep one table per destination and printer filter.".into());
            }
            if entry.preview && !super::preview::supports(&entry.kind) {
                return Err("Preview pictures for this message kind are not supported yet. Set messages.preview to false.".into());
            }
            if entry.address.is_empty() == entry.address_file.is_none() {
                return Err("Set one of messages.address or messages.address_file.".into());
            }
            if entry
                .printer
                .as_ref()
                .is_some_and(|p| p.is_empty() || p.len() > 128)
            {
                return Err("Choose a configured printer ID for messages.printer.".into());
            }

            if entry.per_hour == 0 || entry.per_hour > 100 {
                return Err("Set messages.per_hour between 1 and 100.".into());
            }
            if entry
                .quiet
                .as_deref()
                .is_some_and(|q| super::policy::range(q).is_none())
            {
                return Err("Set messages.quiet as HH:MM-HH:MM, using UTC.".into());
            }
            if !matches!(
                entry.kind.as_str(),
                "ntfy" | "discord" | "slack" | "telegram" | "webhook"
            ) {
                return Err("This message kind is not supported yet. Use ntfy, discord, slack, telegram or webhook.".into());
            }
            if entry.address.len() > 4096
                || entry.token.as_ref().is_some_and(|s| s.len() > 4096)
                || (entry.token.is_some() && entry.token_file.is_some())
            {
                return Err("Check the message destination and use either token or token_file, at most 4096 bytes.".into());
            }
            if entry.events.len() > 5
                || entry.events.is_empty()
                || entry.events.iter().any(|e| !events().contains(e))
                || entry
                    .events
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != entry.events.len()
            {
                return Err(
                    "Choose message events from done, failed, stopped, attention and queue_empty."
                        .into(),
                );
            }
            if entry.kind != "telegram" && entry.address_file.is_none() {
                let uri: axum::http::Uri = entry
                    .address
                    .parse()
                    .map_err(|_| "Check the message address URL.")?;
                if !matches!(uri.scheme_str(), Some("http" | "https"))
                    || uri.host().is_none()
                    || uri.authority().is_some_and(|a| a.as_str().contains('@'))
                {
                    return Err(
                        "Use an HTTP or HTTPS message URL without embedded credentials.".into(),
                    );
                }
            }
        }
        Ok(())
    }
    pub(super) async fn resolved(&self) -> Result<Self, &'static str> {
        async fn secret(path: &std::path::Path) -> Result<String, &'static str> {
            let bytes = super::io::read(path, 4096, true).await.map_err(|_| "Cannot read a private message secret file. Use a regular private UTF-8 file of at most 4096 bytes; printing is not affected.")?;
            String::from_utf8(bytes).map(|s| s.trim().to_owned()).map_err(|_| "Cannot read a private message secret file. Use a regular private UTF-8 file of at most 4096 bytes; printing is not affected.")
        }
        let mut resolved = self.clone();
        if let Some(path) = &self.address_file {
            resolved.address = secret(path).await?;
            resolved.address_file = None;
        }
        if let Some(path) = &self.token_file {
            resolved.token = Some(secret(path).await?);
            resolved.token_file = None;
        }
        Self::validate_all(std::slice::from_ref(&resolved)).map_err(|_| "Message settings are invalid. Check the destination and credentials; printing is not affected.")?;
        Ok(resolved)
    }
    pub(super) fn state_file(&self) -> String {
        // Addresses and tokens never become filenames or diagnostics.
        format!(
            "messages-{}.json",
            crate::safety::hash(
                format!(
                    "{}:{}:{:?}:{:?}",
                    self.kind, self.address, self.address_file, self.printer
                )
                .as_bytes()
            )
        )
    }
}

/// A deliberately secret-free view for config-check and messages list.
#[derive(Serialize)]
pub struct Summary {
    pub kind: String,
    pub events: Vec<String>,
    pub printer_filter: bool,
    pub quiet: Option<String>,
    pub per_hour: u32,
    pub preview: bool,
}
impl Config {
    pub fn summary(&self) -> Summary {
        Summary {
            kind: self.kind.clone(),
            events: self.events.clone(),
            printer_filter: self.printer.is_some(),
            quiet: self.quiet.clone(),
            per_hour: self.per_hour,
            preview: self.preview,
        }
    }
}
