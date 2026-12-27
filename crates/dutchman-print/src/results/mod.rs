//! Human quality judgments, independent of printer outcomes and machine state.
use crate::{backend::Error, history::Record};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

pub mod cli;
pub(crate) mod context;
mod export;
mod store;
pub use export::{csv, decorate, HistoryRow};
#[cfg(test)]
mod tests;

const MAX_COUNT: u32 = 100_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, clap::ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Good,
    Bad,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, clap::ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    #[value(alias = "didn't stick")]
    DidntStick,
    Warped,
    #[value(alias = "layer shift")]
    LayerShift,
    Stringing,
    #[value(alias = "wrong size")]
    WrongSize,
    #[value(alias = "poor surface")]
    PoorSurface,
    #[value(alias = "nozzle clog")]
    NozzleClog,
    #[value(alias = "ran out of filament")]
    RanOutOfFilament,
    #[value(alias = "damaged while removing")]
    DamagedWhileRemoving,
    Other,
}
impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Self::DidntStick => "didnt_stick",
            Self::Warped => "warped",
            Self::LayerShift => "layer_shift",
            Self::Stringing => "stringing",
            Self::WrongSize => "wrong_size",
            Self::PoorSurface => "poor_surface",
            Self::NozzleClog => "nozzle_clog",
            Self::RanOutOfFilament => "ran_out_of_filament",
            Self::DamagedWhileRemoving => "damaged_while_removing",
            Self::Other => "other",
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Judgment {
    pub verdict: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
impl Judgment {
    pub fn validate(&self, pieces: Option<u32>) -> Result<(), Error> {
        if self
            .note
            .as_ref()
            .is_some_and(|n| n.len() > 1024 || n.chars().any(char::is_control))
        {
            return Err(Error::Refused(
                "Use a result note of at most 1024 bytes with no control characters.".into(),
            ));
        }
        if self
            .count
            .is_some_and(|n| n > MAX_COUNT || pieces.is_some_and(|p| n > p))
        {
            return Err(Error::Refused("The good-piece count exceeds the plate count or the 100000-piece limit. Check the count and try again.".into()));
        }
        if self.verdict == Verdict::Good
            && (self.reason.is_some() || self.count.zip(pieces).is_some_and(|(n, p)| n != p))
        {
            return Err(Error::Refused("A good result means every piece is good. Use bad for a partially good plate or a failure reason.".into()));
        }
        if self.verdict == Verdict::Bad && self.count.zip(pieces).is_some_and(|(n, p)| n == p) {
            return Err(Error::Refused(
                "Every piece is counted as good. Use good or correct the count.".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Answer {
    pub printer: String,
    pub job_id: String,
    pub started_at: String,
    pub recorded_at: String,
    #[serde(flatten)]
    pub judgment: SavedJudgment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_preset: Option<String>,
}
// Saved answers ignore future fields; request bodies deliberately reject misspellings.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SavedJudgment {
    pub verdict: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
impl Answer {
    pub fn text(&self) -> String {
        format!(
            "{}{}{}{}",
            if self.judgment.verdict == Verdict::Good {
                "good"
            } else {
                "bad"
            },
            self.judgment
                .count
                .map_or(String::new(), |n| format!(", {n} good pieces")),
            self.judgment.reason.map_or(String::new(), |r| format!(
                ", {}",
                r.code().replace('_', " ")
            )),
            self.judgment
                .note
                .as_ref()
                .map_or(String::new(), |n| format!(": {n}"))
        )
    }
    fn key(&self) -> String {
        identity(&self.printer, &self.job_id, &self.started_at)
    }
}
fn identity(printer: &str, job: &str, start: &str) -> String {
    // Length-prefix each part: neither delimiters in job names nor timestamps can collide.
    crate::safety::hash(
        format!(
            "{}:{printer}{}:{job}{}:{start}",
            printer.len(),
            job.len(),
            start.len()
        )
        .as_bytes(),
    )
}
fn key(record: &Record) -> Option<String> {
    Some(identity(
        &record.printer,
        record.job_id.as_deref()?,
        record.started_at.as_deref()?,
    ))
}
pub fn ended(record: &Record) -> bool {
    record.job_id.is_some()
        && record.started_at.is_some()
        && matches!(
            record.outcome.as_str(),
            "done" | "failed" | "stopped" | "cancelled"
        )
}
#[derive(Default)]
pub struct Results {
    answers: Vec<Answer>,
    latest: BTreeMap<String, usize>,
    pub warning: Option<String>,
}
impl Results {
    /// Newest judgment for this exact execution. Never matches another start of the same job.
    pub fn newest(&self, record: &Record) -> Option<&Answer> {
        self.answers.get(*self.latest.get(&key(record)?)?)
    }
    fn add(&mut self, answer: Answer) {
        self.latest.insert(answer.key(), self.answers.len());
        self.answers.push(answer);
    }
}
/// Read once and reuse `Results::newest` for many records. No machine or history locks.
pub async fn load(root: &Path) -> Result<Results, Error> {
    let _permit = store::query_permit(root).await?;
    store::load(root).await
}
#[derive(Clone, Default, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[arg(long)]
    pub printer: Option<String>,
    #[arg(long)]
    pub since: Option<String>,
    #[arg(long)]
    pub limit: Option<usize>,
}
impl Filter {
    pub fn validate(&self) -> Result<(), Error> {
        if self.limit.is_some_and(|n| n == 0 || n > 10000) {
            return Err(Error::Refused("Use a result limit from 1 to 10000.".into()));
        }
        self.since
            .as_deref()
            .map(crate::history::parse_time)
            .transpose()
            .map_err(Error::Refused)?;
        Ok(())
    }
    fn matches(&self, r: &Record) -> bool {
        self.printer.as_ref().is_none_or(|p| p == &r.printer)
            && self.since.as_deref().is_none_or(|s| {
                crate::history::parse_time(s)
                    .ok()
                    .zip(crate::history::parse_time(&r.ended_at).ok())
                    .is_some_and(|(since, end)| end >= since)
            })
    }
}
#[derive(Serialize)]
pub struct Unjudged {
    pub prints: Vec<Record>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}
pub async fn list(root: &Path, filter: &Filter) -> Result<Unjudged, Error> {
    filter.validate()?;
    let _permit = store::query_permit(root).await?;
    let results = store::load(root).await?;
    let mut prints = store::history(root).await?;
    prints.retain(|r| ended(r) && filter.matches(r) && results.newest(r).is_none());
    prints.sort_by_cached_key(|r| std::cmp::Reverse(crate::history::parse_time(&r.ended_at).ok()));
    prints.truncate(filter.limit.unwrap_or(100));
    Ok(Unjudged {
        prints,
        warning: results.warning,
    })
}
async fn find(root: &Path, job: &str) -> Result<Record, Error> {
    let mut records = store::history(root).await?;
    records.reverse();
    let record = records.into_iter().find(|r| r.job_id.as_deref() == Some(job))
        .ok_or_else(|| Error::Refused("This job has no ended history record. Wait for it to finish and reconcile its outcome, then try result again.".into()))?;
    if !ended(&record) {
        return Err(Error::Refused(
            "This job's outcome is unresolved. Reconcile it before recording a result.".into(),
        ));
    }
    Ok(record)
}
pub async fn save(root: &Path, job: &str, judgment: Judgment) -> Result<Answer, Error> {
    let _permit = store::query_permit(root).await?;
    judgment.validate(None)?;
    let r = find(root, job).await?;
    let context = context::read(root, job).await.unwrap_or_default();
    judgment.validate(context.pieces)?;
    let answer = Answer {
        printer: r.printer,
        job_id: r.job_id.ok_or(Error::NotFound)?,
        started_at: r.started_at.ok_or(Error::NotFound)?,
        recorded_at: crate::history::now(),
        judgment: SavedJudgment {
            verdict: judgment.verdict,
            count: judgment.count.or(if judgment.verdict == Verdict::Good {
                context.pieces
            } else {
                Some(0)
            }),
            reason: judgment.reason,
            note: judgment.note,
        },
        pieces: context.pieces,
        filament_preset: context.filament_preset,
    };
    store::append(root, answer.clone()).await?;
    Ok(answer)
}
#[derive(Serialize)]
pub struct Shown {
    pub history: Record,
    /// Append order, oldest first; the last answer counts.
    pub answers: Vec<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}
pub async fn show(root: &Path, job: &str) -> Result<Shown, Error> {
    let _permit = store::query_permit(root).await?;
    let history = find(root, job).await?;
    let results = store::load(root).await?;
    let wanted = key(&history);
    let answers = results
        .answers
        .into_iter()
        .filter(|a| Some(a.key()) == wanted)
        .collect();
    Ok(Shown {
        history,
        answers,
        warning: results.warning,
    })
}
#[derive(Default, Serialize)]
pub struct Counts {
    pub answered: u64,
    pub unanswered: u64,
    pub good_pieces: u64,
    pub bad_pieces: u64,
    pub unknown_piece_counts: u64,
    /// Counts of judged prints, not inferred numbers of defective pieces.
    pub reasons: BTreeMap<String, u64>,
}
impl Counts {
    fn add(&mut self, answer: Option<&Answer>) {
        let Some(a) = answer else {
            self.unanswered += 1;
            return;
        };
        self.answered += 1;
        if let Some(good) = a.judgment.count {
            self.good_pieces += u64::from(good);
        }
        if let Some((pieces, good)) = a.pieces.zip(a.judgment.count) {
            self.bad_pieces += u64::from(pieces.saturating_sub(good));
        } else {
            self.unknown_piece_counts += 1;
        }
        if let Some(reason) = a.judgment.reason {
            *self.reasons.entry(reason.code().into()).or_default() += 1;
        }
    }
}
#[derive(Serialize)]
pub struct Summary {
    pub total: Counts,
    pub printers: BTreeMap<String, Counts>,
    pub filament_presets: BTreeMap<String, Counts>,
    pub files: BTreeMap<String, Counts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}
pub async fn summary(root: &Path, filter: &Filter) -> Result<Summary, Error> {
    filter.validate()?;
    if filter.limit.is_some() {
        return Err(Error::Refused(
            "A result summary covers every matching print. Drop --limit.".into(),
        ));
    }
    let _permit = store::query_permit(root).await?;
    let results = store::load(root).await?;
    let records = store::history(root).await?;
    let (contexts, context_warning) = match context::load_all(root).await {
        Ok(contexts) => (contexts, None),
        Err(_) => (BTreeMap::new(), Some(context::WARNING)),
    };
    #[cfg(test)]
    tests::summary_checkpoint(root).await;
    let mut summary = Summary {
        total: Counts::default(),
        printers: BTreeMap::new(),
        filament_presets: BTreeMap::new(),
        files: BTreeMap::new(),
        warning: match (results.warning.clone(), context_warning) {
            (Some(warning), Some(context)) => Some(format!("{warning} {context}")),
            (warning, None) => warning,
            (None, Some(context)) => Some(context.into()),
        },
    };
    for r in records.iter().filter(|r| ended(r) && filter.matches(r)) {
        let answer = results.newest(r);
        summary.total.add(answer);
        summary
            .printers
            .entry(r.printer.clone())
            .or_default()
            .add(answer);
        let preset = answer
            .and_then(|a| a.filament_preset.as_deref())
            .or_else(|| {
                contexts
                    .get(r.job_id.as_deref()?)
                    .and_then(|c| c.filament_preset.as_deref())
            });
        summary
            .filament_presets
            .entry(preset.unwrap_or("Unknown").into())
            .or_default()
            .add(answer);
        summary
            .files
            .entry(r.file_name.clone().unwrap_or_else(|| "Unknown".into()))
            .or_default()
            .add(answer);
    }
    Ok(summary)
}

/// Doctor validates journals without taking result, history, or machine locks.
pub(crate) fn valid_saved(bytes: &[u8], context: bool) -> bool {
    if bytes.len() as u64 > store::MAX_BYTES || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
        return false;
    }
    if bytes.is_empty() {
        return true;
    }
    let mut count = 0usize;
    bytes
        .strip_suffix(b"\n")
        .unwrap_or(bytes)
        .split(|byte| *byte == b'\n')
        .all(|line| {
            count = count.saturating_add(1);
            count <= if context { 100_000 } else { store::MAX_ANSWERS }
                && line.len() as u64 <= store::MAX_LINE
                && if context {
                    serde_json::from_slice::<context::Context>(line)
                        .is_ok_and(|row| row.validate().is_ok())
                } else {
                    serde_json::from_slice::<Answer>(line)
                        .is_ok_and(|row| store::answer_valid(&row))
                }
        })
}
