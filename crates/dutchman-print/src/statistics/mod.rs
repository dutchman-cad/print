//! Read-only farm statistics. No machine actions and no action locks.
mod analysis;
mod cli;
mod export;
pub(crate) mod http;
mod store;

pub use analysis::{Factor, Findings};
pub use cli::{run, Flags};
pub use http::decorate;
#[cfg(test)]
mod tests;
pub use store::query;
pub(crate) use store::{archive_prefix, valid_saved};

use crate::backend::Error;
use crate::history::{parse_time, Record};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use time::{Duration, OffsetDateTime, UtcOffset};

const MAX_RECORDS: usize = 100_000;
const MAX_GROUPS: usize = 4096;
const MAX_SECONDS: u64 = 366 * 86400;
const UNKNOWN: &str = "unknown";

/// Optional facts saved with new history; missing facts are never inferred from filenames.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Metadata {
    pub material: Option<String>,
    pub slicer: Option<String>,
    pub reason: Option<String>,
}
impl Metadata {
    pub fn is_empty(&self) -> bool {
        self.material.is_none() && self.slicer.is_none() && self.reason.is_none()
    }
    pub(crate) fn prepared(
        backend: &dyn crate::backend::Backend,
        printer: &str,
        options: &crate::backend::Options,
        sliced: bool,
    ) -> Self {
        if sliced {
            return Self::default();
        }
        Self {
            material: options
                .filament_profile
                .clone()
                .or_else(|| {
                    backend
                        .queue_profile(printer)
                        .and_then(|(_, o)| o.filament_profile)
                })
                .map(|s| label(&s)),
            slicer: backend.statistics_slicer(printer).map(|s| label(&s)),
            reason: None,
        }
    }
    /// Only exact, public, credential-free reason codes are accepted automatically.
    /// Arbitrary backend detail can contain private addresses, so is not copied.
    pub(crate) fn reason(detail: Option<&str>) -> Option<String> {
        detail
            .filter(|s| {
                matches!(
                    *s,
                    "Print failed."
                        | "Simulated print failure."
                        | "The simulated printer failed the job."
                        | "Stopped at the printer."
                )
            })
            .map(str::to_owned)
    }
}
fn label(s: &str) -> String {
    crate::history::label(s)
}
fn error() -> Error {
    Error::Refused("Statistics input is too large or has invalid dates. Use a narrower period or repair the saved history.".into())
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, clap::ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum By {
    #[default]
    Printer,
    Material,
    File,
    Weekday,
    Month,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Filter {
    pub since: Option<String>,
    pub until: Option<String>,
    #[serde(default)]
    pub by: By,
}
impl Filter {
    fn bounds(&self) -> Result<(Option<OffsetDateTime>, Option<OffsetDateTime>), Error> {
        let since = self
            .since
            .as_deref()
            .map(parse_time)
            .transpose()
            .map_err(Error::Refused)?;
        let until = self
            .until
            .as_deref()
            .map(parse_time)
            .transpose()
            .map_err(Error::Refused)?;
        if since.zip(until).is_some_and(|(s, u)| s >= u) {
            return Err(Error::Refused(
                "Statistics since must be before until. Choose an increasing period.".into(),
            ));
        }
        Ok((since, until))
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Totals {
    pub count: u64,
    pub done: u64,
    pub failed: u64,
    pub stopped: u64,
    pub cancelled: u64,
    pub unknown: u64,
    pub timed: u64,
    pub seconds: u64,
    pub hours: f64,
    pub success_rate: Option<f64>,
    pub average_seconds: Option<f64>,
    pub longest_seconds: Option<u64>,
    pub estimated_weight_g: Option<f64>,
    pub weight_samples: u64,
    pub time_comparisons: u64,
    pub real_minus_estimated_seconds: f64,
}
impl Totals {
    fn add(&mut self, r: &Record) {
        self.count = self.count.saturating_add(1);
        let n = match r.outcome.as_str() {
            "done" => &mut self.done,
            "failed" => &mut self.failed,
            "stopped" => &mut self.stopped,
            "cancelled" => &mut self.cancelled,
            _ => &mut self.unknown,
        };
        *n = n.saturating_add(1);
        if let Some(s) = r.duration_seconds.filter(|s| *s <= MAX_SECONDS) {
            self.timed = self.timed.saturating_add(1);
            self.seconds = self.seconds.saturating_add(s);
            self.longest_seconds = Some(self.longest_seconds.unwrap_or(0).max(s));
            if r.outcome == "done" {
                if let Some(e) = r
                    .estimate
                    .as_ref()
                    .and_then(|e| e.seconds)
                    .filter(|s| *s > 0 && *s <= MAX_SECONDS)
                {
                    self.time_comparisons = self.time_comparisons.saturating_add(1);
                    self.real_minus_estimated_seconds += s as f64 - e as f64;
                }
            }
        }
        if r.outcome == "done" {
            if let Some(g) = r
                .estimate
                .as_ref()
                .and_then(|e| e.filament_g)
                .filter(|g| g.is_finite() && *g > 0.0 && *g <= 1_000_000.0)
            {
                self.weight_samples = self.weight_samples.saturating_add(1);
                self.estimated_weight_g = Some(self.estimated_weight_g.unwrap_or(0.0) + g);
            }
        }
        self.finish();
    }
    fn merge(&mut self, other: &Self) {
        macro_rules! add { ($($f:ident),*) => { $(self.$f = self.$f.saturating_add(other.$f);)* }; }
        add!(
            count,
            done,
            failed,
            stopped,
            cancelled,
            unknown,
            timed,
            seconds,
            weight_samples,
            time_comparisons
        );
        self.longest_seconds = self.longest_seconds.max(other.longest_seconds);
        if let Some(g) = other.estimated_weight_g {
            self.estimated_weight_g = Some(self.estimated_weight_g.unwrap_or(0.0) + g);
        }
        self.real_minus_estimated_seconds += other.real_minus_estimated_seconds;
        self.finish();
    }
    fn finish(&mut self) {
        self.hours = self.seconds as f64 / 3600.0;
        // Unknown outcomes stay in the denominator, never counted as successes.
        self.success_rate = (self.count > 0).then_some(self.done as f64 / self.count as f64);
        self.average_seconds = (self.timed > 0).then_some(self.seconds as f64 / self.timed as f64);
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Group {
    pub key: String,
    pub totals: Totals,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BusyWeek {
    pub printer: String,
    pub week: String,
    pub busy_seconds: u64,
    pub observed_seconds: u64,
    pub share: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub by: By,
    pub since: Option<String>,
    pub until: Option<String>,
    pub totals: Totals,
    pub groups: Vec<Group>,
    pub busy_weeks: Vec<BusyWeek>,
    pub findings: analysis::Findings,
    pub estimates: Vec<analysis::Factor>,
    pub notes: Vec<String>,
}
fn group_key(r: &Record, by: By, end: OffsetDateTime) -> String {
    match by {
        By::Printer => label(&r.printer),
        By::Material => r
            .statistics
            .material
            .as_deref()
            .map(label)
            .unwrap_or_else(|| UNKNOWN.into()),
        By::File => r
            .source
            .as_deref()
            .or(r.file_name.as_deref())
            .map(label)
            .unwrap_or_else(|| UNKNOWN.into()),
        By::Weekday => format!("{} {}", end.weekday().number_from_monday(), end.weekday()),
        By::Month => format!("{:04}-{:02}", end.year(), u8::from(end.month())),
    }
}
fn entry(map: &mut BTreeMap<String, Totals>, key: String) -> &mut Totals {
    let key = if map.len() < MAX_GROUPS || map.contains_key(&key) {
        key
    } else {
        "[other groups]".into()
    };
    map.entry(key).or_default()
}
/// UTC calendar groups; timestamps' explicit offsets are honored, with no host timezone.
/// Counts select end times in [since, until). Busy time is interval union clipped to that period.
pub fn summarize(
    records: &[Record],
    filter: &Filter,
    now: OffsetDateTime,
) -> Result<Report, Error> {
    if records.len() > MAX_RECORDS {
        return Err(error());
    }
    let (since, until) = filter.bounds()?;
    let mut totals = Totals::default();
    let mut groups = BTreeMap::new();
    let mut selected = Vec::new();
    for r in records.iter().filter(|r| r.outcome != "bed_clear") {
        let end = parse_time(&r.ended_at)
            .map_err(|_| error())?
            .to_offset(UtcOffset::UTC);
        if since.is_some_and(|s| end < s) || until.is_some_and(|u| end >= u) {
            continue;
        }
        totals.add(r);
        entry(&mut groups, group_key(r, filter.by, end)).add(r);
        selected.push(r);
    }
    let (findings, estimates) = analysis::analyze(&selected, now);
    Ok(Report {
        by: filter.by, since: filter.since.clone(), until: filter.until.clone(), totals,
        groups: groups.into_iter().map(|(key,totals)| Group { key, totals }).collect(),
        busy_weeks: busy(records, since, until.unwrap_or(now))?, findings, estimates,
        notes: vec!["UTC calendar; unknown outcomes are separate. Weight is estimated for successful prints only. Material means the saved filament preset, not a measured material.".into(), "Findings and estimate factors cover retained history only. Missing reasons, materials and slicers are unknown; backfilling them is not supported yet.".into()],
    })
}
fn busy(
    records: &[Record],
    since: Option<OffsetDateTime>,
    until: OffsetDateTime,
) -> Result<Vec<BusyWeek>, Error> {
    let mut intervals = BTreeMap::<(String, i64), Vec<(i64, i64)>>::new();
    let mut count = 0usize;
    for r in records.iter().filter(|r| r.outcome != "bed_clear") {
        let Some(start) = r.started_at.as_deref().and_then(|s| parse_time(s).ok()) else {
            continue;
        };
        let Ok(end) = parse_time(&r.ended_at) else {
            continue;
        };
        if end < start || (end - start).whole_seconds() > MAX_SECONDS as i64 {
            continue;
        }
        let start = since
            .map_or(start, |s| s.max(start))
            .to_offset(UtcOffset::UTC);
        let end = end.min(until);
        if start >= end {
            continue;
        }
        let midnight = start.date().midnight().assume_utc();
        let mut week = midnight
            .checked_sub(Duration::days(i64::from(
                start.weekday().number_days_from_monday(),
            )))
            .ok_or_else(error)?;
        while week < end {
            count += 1;
            if count > 1_000_000 {
                return Err(error());
            }
            let next = week.checked_add(Duration::days(7)).ok_or_else(error)?;
            intervals
                .entry((label(&r.printer), week.unix_timestamp()))
                .or_default()
                .push((
                    start.max(week).unix_timestamp(),
                    end.min(next).unix_timestamp(),
                ));
            week = next;
        }
    }
    intervals
        .into_iter()
        .map(|((printer, stamp), mut spans)| {
            spans.sort_unstable();
            let mut total = 0i64;
            let mut right = i64::MIN;
            for (left, end) in spans {
                total += (end - left.max(right)).max(0);
                right = right.max(end);
            }
            let week = OffsetDateTime::from_unix_timestamp(stamp).map_err(|_| error())?;
            let observed = (until.unix_timestamp().min(stamp.saturating_add(604800))
                - since.map_or(stamp, |s| s.unix_timestamp().max(stamp)))
            .max(0) as u64;
            Ok(BusyWeek {
                printer,
                week: week.date().to_string(),
                busy_seconds: total as u64,
                observed_seconds: observed,
                share: if observed > 0 {
                    total as f64 / observed as f64
                } else {
                    0.0
                },
            })
        })
        .collect()
}
