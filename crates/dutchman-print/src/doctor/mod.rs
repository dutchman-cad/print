//! Read-only troubleshooting, isolated from service state and machine command locks.
//! Only explicit report export and local cube slicing write files.
mod access;
mod care;
mod computer;
mod printers;
mod process;
mod saved;
mod service;
mod slicers;
#[cfg(test)]
mod tests;

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(clap::Args, Default)]
pub struct Flags {
    /// Print the complete checklist as JSON.
    #[arg(long)]
    pub json: bool,
    /// Slice a built-in cube locally with each printer's presets (one minute each).
    #[arg(long)]
    pub slice: bool,
    /// Save a private, anonymized text report to a new file.
    #[arg(long, value_name = "FILE.txt")]
    pub report: Option<PathBuf>,
    /// Local service address to check; loopback only.
    #[arg(long, default_value = "127.0.0.1:8730")]
    pub listen: Option<std::net::SocketAddr>,
    /// Read this service log; no log text is included in the report.
    #[arg(long)]
    pub log_file: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultKind {
    Fine,
    LookAtThis,
    Broken,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub result: ResultKind,
    pub sentence: String,
    pub next_step: String,
}
impl Check {
    // All prose comes from this module's fixed vocabulary, never printer replies,
    // process output, config values, paths, or log lines. Subjects are ordinal aliases.
    fn new(
        name: impl Into<String>,
        result: ResultKind,
        sentence: impl Into<String>,
        next: &str,
    ) -> Self {
        Self {
            name: name.into(),
            result,
            sentence: sentence.into(),
            next_step: next.into(),
        }
    }
    fn unknown(name: impl Into<String>, sentence: &str, next: &str) -> Self {
        Self::new(name, ResultKind::LookAtThis, sentence, next)
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u8,
    pub version: &'static str,
    pub checks: Vec<Check>,
    /// Index of the first broken check, otherwise the first check needing attention.
    pub first: Option<usize>,
    pub ok: bool,
}
impl Report {
    fn new(checks: Vec<Check>) -> Self {
        let first = checks
            .iter()
            .position(|c| c.result == ResultKind::Broken)
            .or_else(|| {
                checks
                    .iter()
                    .position(|c| c.result == ResultKind::LookAtThis)
            });
        let ok = !checks.iter().any(|c| c.result == ResultKind::Broken);
        Self {
            schema: 1,
            version: env!("CARGO_PKG_VERSION"),
            checks,
            first,
            ok,
        }
    }
    pub fn text(&self) -> String {
        let mut out = format!("Dutchman Print doctor {}\nSubjects use config order: printer-1, slicer-1; config-file, data-folder, service-log.\n", self.version);
        if let Some(check) = self.first.and_then(|i| self.checks.get(i)) {
            out.push_str(&format!("First: {}: {}\n", check.name, check.next_step));
        }
        for check in &self.checks {
            let result = match check.result {
                ResultKind::Fine => "fine",
                ResultKind::LookAtThis => "look at this",
                ResultKind::Broken => "broken",
            };
            out.push_str(&format!(
                "{}: {result}. {} Next: {}\n",
                check.name, check.sentence, check.next_step
            ));
        }
        out
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::private_write::Pending::create(path, &self.text())
            .map_err(|_| {
                "Cannot save the doctor report. Choose a new file in a private writable folder."
            })?
            .keep();
        Ok(())
    }
}

/// Invalid config does not suppress computer and service checks. No state is restored,
/// repaired, quarantined or locked; a damaged report cannot affect a running service.
pub async fn run(flags: &Flags, path: &Path, data: &Path) -> Report {
    let config = if computer::privacy(path, "config-file").result != ResultKind::Broken {
        computer::read(path, crate::config::MAX_CONFIG_BYTES)
            .ok()
            .and_then(|text| crate::config::Config::from_text(&text, None).ok())
    } else {
        None
    };
    let config_check = Check::new(
        "config-file",
        if config.is_some() {
            ResultKind::Fine
        } else {
            ResultKind::Broken
        },
        if config.is_some() {
            "The config is readable and valid."
        } else {
            "The config cannot be read or validated."
        },
        if config.is_some() {
            "No change needed."
        } else {
            "Run config-check to locate the mistake; check the file and its private permissions."
        },
    );
    let (computer, slicers, printers, service) = tokio::join!(
        computer::check(path, data),
        slicers::check(config.as_ref(), data, flags.slice),
        printers::check(config.as_ref()),
        service::check(flags, path)
    );
    let mut checks = vec![config_check];
    checks.extend(access::check(config.as_ref(), path));
    checks.extend(computer);
    checks.extend(slicers);
    checks.extend(printers);
    checks.extend(service);
    Report::new(checks)
}
