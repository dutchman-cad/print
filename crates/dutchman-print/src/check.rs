//! Read-only checklist. This module calls only the backend's telemetry method.
use crate::backend::{Backend, Error, Estimate, Printer};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

#[derive(Serialize)]
pub struct Read {
    pub step: u8,
    pub elapsed_ms: u128,
    pub within_budget: bool,
    pub status: Printer,
}
#[derive(Serialize)]
pub struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<crate::cost::Cost>,
    pub printer: String,
    pub budget_ms: u64,
    pub reads: Vec<Read>,
    pub stable_state: bool,
    pub estimate_present: Option<bool>,
    pub estimate: Option<Estimate>,
}
impl Report {
    pub fn summary(&self) -> String {
        let mut text = format!("Read-only check: {}\n", self.printer);
        let degrees =
            |value: Option<f64>| value.map_or("not reported".into(), |value| format!("{value} C"));
        for read in &self.reads {
            let detail = read
                .status
                .detail
                .as_ref()
                .map(|detail| format!(" ({})", crate::terminal_line(detail)))
                .unwrap_or_default();
            text.push_str(&format!(
                "Read {}: {}{detail}; nozzle {}, bed {}; {} ms / {} ms: {}\n",
                read.step,
                read.status.state,
                degrees(read.status.nozzle_temperature),
                degrees(read.status.bed_temperature),
                read.elapsed_ms,
                self.budget_ms,
                if read.within_budget {
                    "within budget"
                } else {
                    "over budget; check connectivity"
                }
            ));
        }
        text.push_str(&format!("Stable state mapping: {}\n", self.stable_state));
        if let Some(present) = self.estimate_present {
            text.push_str(&format!(
                "Preparation only; estimate present: {present}. Nothing uploaded or started.\n"
            ));
            if let Some(note) = self.estimate.as_ref().and_then(|e| e.note.as_ref()) {
                text.push_str(&crate::terminal_line(note));
                text.push('\n');
            }
        }
        text
    }
}
/// Why the checklist could not produce a report.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("Use a printer id containing letters, digits, hyphens or underscores.")]
    Id,
    #[error("Status read timed out. Check connectivity and try again.")]
    Timeout,
    #[error("{0}")]
    Files(&'static str),
    #[error(transparent)]
    Backend(#[from] Error),
}

pub async fn read(
    backend: &dyn Backend,
    printer: &str,
    out: Option<&Path>,
) -> Result<Report, Failure> {
    // IDs become filenames. Refuse path components even for direct library callers.
    if printer.is_empty()
        || printer.len() > 128
        || !printer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Failure::Id);
    }
    if let Some(out) = out {
        std::fs::create_dir_all(out).map_err(|_| {
            Failure::Files("Cannot create status output folder. Check its permissions.")
        })?;
    }
    let mut reads = Vec::new();
    for step in 1..=2 {
        let start = Instant::now();
        let mut status =
            tokio::time::timeout(std::time::Duration::from_secs(15), backend.printer(printer))
                .await
                .map_err(|_| Failure::Timeout)??;
        let elapsed_ms = start.elapsed().as_millis();
        // Backend reports contain no credentials. Remove private job identifiers and paths too.
        status.job_path = None;
        status.job_name = None;
        status.job_id = None;
        if let Some(out) = out {
            let bytes = serde_json::to_vec_pretty(&status)
                .map_err(|_| Failure::Files("Cannot encode status report."))?;
            let path = out.join(format!("{printer}-{step}.json"));
            // Never follow or overwrite an existing file (including a symlink).
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|_| {
                    Failure::Files("Cannot save status read. Choose a fresh output folder.")
                })?;
            file.write_all(&bytes)
                .map_err(|_| Failure::Files("Cannot save status read. Check available space."))?;
        }
        reads.push(Read {
            step,
            elapsed_ms,
            within_budget: elapsed_ms <= 4000,
            status,
        });
    }
    let stable_state = reads.first().zip(reads.get(1)).is_some_and(|(a, b)| {
        a.status.state == b.status.state && a.status.detail == b.status.detail
    });
    Ok(Report {
        printer: printer.into(),
        budget_ms: 4000,
        reads,
        stable_state,
        estimate_present: None,
        cost: None,
        estimate: None,
    })
}

#[cfg(test)]
mod summary_text_tests {
    use super::*;

    #[test]
    fn summary_uses_plain_temperatures_and_optional_detail() {
        let mut report = Report {
            printer: "synthetic".into(),
            budget_ms: 4000,
            reads: Vec::new(),
            stable_state: true,
            estimate_present: None,
            cost: None,
            estimate: None,
        };
        for (step, detail, nozzle, bed) in [
            (1, Some("Ready"), Some(201.5), Some(60.0)),
            (2, None, None, None),
        ] {
            let status: Printer = serde_json::from_value(serde_json::json!({
                "id": "synthetic", "name": "Synthetic", "model": "Synthetic",
                "state": "idle", "controls": [], "detail": detail,
                "nozzle_temperature": nozzle, "bed_temperature": bed
            }))
            .unwrap();
            report.reads.push(Read {
                step,
                elapsed_ms: 12,
                within_budget: true,
                status,
            });
        }
        assert_eq!(
            report.summary(),
            [
                "Read-only check: synthetic",
                "Read 1: idle (Ready); nozzle 201.5 C, bed 60 C; 12 ms / 4000 ms: within budget",
                "Read 2: idle; nozzle not reported, bed not reported; 12 ms / 4000 ms: within budget",
                "Stable state mapping: true",
                "",
            ]
            .join("\n")
        );
    }
}
