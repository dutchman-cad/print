//! Result command arguments and readable reports; transport lives in the ordinary API client.
use super::*;
#[derive(clap::Args)]
pub struct Flags {
    /// Job id, or list, show, summary.
    pub target: String,
    /// good or bad for a job; the job id for show.
    pub value: Option<String>,
    #[arg(long)]
    pub count: Option<u32>,
    #[arg(long, value_enum)]
    pub reason: Option<Reason>,
    #[arg(long)]
    pub note: Option<String>,
    #[command(flatten)]
    pub filter: Filter,
    #[arg(long, default_value = "http://127.0.0.1:8730")]
    pub server: String,
    #[arg(long, default_value = "dutchman")]
    pub user: String,
    #[arg(long)]
    pub json: bool,
}
fn segment(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
impl Flags {
    /// Method, API path, and JSON body. Validation happens before any connection.
    pub fn request(&self) -> Result<(&'static str, String, serde_json::Value), Error> {
        self.filter.validate()?;
        let judgment_flags = self.count.is_some() || self.reason.is_some() || self.note.is_some();
        let filter_flags = self.filter.printer.is_some()
            || self.filter.since.is_some()
            || self.filter.limit.is_some();
        match self.target.as_str() {
            "list" | "summary" => {
                if judgment_flags
                    || self.value.is_some()
                    || (self.target == "summary" && self.filter.limit.is_some())
                {
                    return Err(Error::Refused("Use result list with --printer, --since or --limit, or result summary with --printer or --since.".into()));
                }
                let mut query = Vec::new();
                if let Some(printer) = &self.filter.printer {
                    query.push(format!("printer={}", segment(printer)));
                }
                if let Some(since) = &self.filter.since {
                    query.push(format!("since={}", segment(since)));
                }
                if let Some(limit) = self.filter.limit {
                    query.push(format!("limit={limit}"));
                }
                let path = if self.target == "summary" {
                    "/api/v1/results/summary"
                } else {
                    "/api/v1/results"
                };
                Ok((
                    "GET",
                    format!("{path}?{}", query.join("&")),
                    serde_json::Value::Null,
                ))
            }
            "show" => {
                if judgment_flags || filter_flags {
                    return Err(Error::Refused(
                        "Use result show JOB without judgment or list options.".into(),
                    ));
                }
                let job = self
                    .value
                    .as_deref()
                    .ok_or_else(|| Error::Refused("Choose a job: result show JOB.".into()))?;
                Ok((
                    "GET",
                    format!("/api/v1/results/{}", segment(job)),
                    serde_json::Value::Null,
                ))
            }
            job => {
                if filter_flags {
                    return Err(Error::Refused(
                        "Use --printer, --since and --limit with result list or summary.".into(),
                    ));
                }
                let verdict = match self.value.as_deref() {
                    Some("good") => Verdict::Good, Some("bad") => Verdict::Bad,
                    _ => return Err(Error::Refused("Choose result JOB good or result JOB bad, or use result list, show or summary.".into())),
                };
                let judgment = Judgment {
                    verdict,
                    count: self.count,
                    reason: self.reason,
                    note: self.note.clone(),
                };
                judgment.validate(None)?;
                Ok((
                    "POST",
                    format!("/api/v1/results/{}", segment(job)),
                    serde_json::to_value(judgment).map_err(store::error)?,
                ))
            }
        }
    }
}
pub fn text(target: &str, value: serde_json::Value) -> Result<String, Error> {
    match target {
        "list" => {
            let prints: Vec<Record> =
                serde_json::from_value(value.get("prints").cloned().unwrap_or_default())
                    .map_err(store::error)?;
            let mut text = prints
                .iter()
                .map(|r| {
                    format!(
                        "{} {} {} {}",
                        r.ended_at,
                        r.printer,
                        r.job_id.as_deref().unwrap_or("-"),
                        r.job_name.as_deref().unwrap_or("Print")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if prints.is_empty() {
                text.push_str("Every resolved print has an answer.");
            }
            if let Some(warning) = value.get("warning").and_then(|v| v.as_str()) {
                text.push_str(&format!("\n{warning}"));
            }
            Ok(text)
        }
        "summary" => {
            let mut out = String::new();
            for group in ["total", "printers", "filament_presets", "files"] {
                let Some(values) = value.get(group) else {
                    continue;
                };
                let rows: Vec<(&str, &serde_json::Value)> = if group == "total" {
                    vec![("Farm", values)]
                } else {
                    values
                        .as_object()
                        .map(|o| o.iter().map(|(k, v)| (k.as_str(), v)).collect())
                        .unwrap_or_default()
                };
                for (name, counts) in rows {
                    out.push_str(&format!("{group}: {name}: {} good pieces, {} bad pieces; {} answered, {} without an answer, {} with unknown piece counts\n", counts.get("good_pieces").unwrap_or(&serde_json::Value::Null), counts.get("bad_pieces").unwrap_or(&serde_json::Value::Null), counts.get("answered").unwrap_or(&serde_json::Value::Null), counts.get("unanswered").unwrap_or(&serde_json::Value::Null), counts.get("unknown_piece_counts").unwrap_or(&serde_json::Value::Null)));
                    if let Some(reasons) = counts.get("reasons").and_then(|v| v.as_object()) {
                        for (reason, count) in reasons {
                            out.push_str(&format!(
                                "  {}: {count} prints\n",
                                reason.replace('_', " ")
                            ));
                        }
                    }
                }
            }
            if let Some(warning) = value.get("warning").and_then(|v| v.as_str()) {
                out.push_str(warning);
            }
            Ok(out)
        }
        "show" => {
            let shown: ShownRead = serde_json::from_value(value).map_err(store::error)?;
            let mut out = shown
                .answers
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    format!(
                        "{} {}{}",
                        a.recorded_at,
                        a.text(),
                        if i + 1 == shown.answers.len() {
                            " (newest)"
                        } else {
                            ""
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if shown.answers.is_empty() {
                out.push_str("This print has no answer yet.");
            }
            if let Some(warning) = shown.warning {
                out.push_str(&format!("\n{warning}"));
            }
            Ok(out)
        }
        _ => Ok(format!(
            "Result saved: {}",
            serde_json::from_value::<Answer>(value)
                .map_err(store::error)?
                .text()
        )),
    }
}
#[derive(Deserialize)]
struct ShownRead {
    answers: Vec<Answer>,
    warning: Option<String>,
}
