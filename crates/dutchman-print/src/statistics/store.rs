//! The checkpoint contains only evicted records. History's OS lock serializes both files.
//! Save checkpoint first; its last-evicted digest suppresses replay before/after rotation.
use super::*;
use std::path::Path;
use tokio::io::AsyncReadExt as _;
const MAX_BYTES: u64 = 16 << 20;
#[derive(Default, Deserialize, Serialize)]
struct Saved {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    last: Option<String>,
    #[serde(default)]
    last_outcome: Option<String>,
    #[serde(default)]
    totals: Totals,
    #[serde(default)]
    groups: BTreeMap<String, BTreeMap<String, Totals>>,
    #[serde(default)]
    incomplete: bool,
}
fn storage_error() -> Error {
    Error::Failed("Cannot save statistics.json. Check the private data folder and available space; printer actions are unaffected.".into())
}
fn digest(r: &Record) -> Result<String, Error> {
    let bytes = serde_json::to_vec(&(&r.printer, &r.job_id, &r.started_at, &r.ended_at))
        .map_err(|_| storage_error())?;
    Ok(crate::safety::hash(&bytes))
}
fn dimension(by: By) -> &'static str {
    match by {
        By::Printer => "printer",
        By::Material => "material",
        By::File => "file",
        By::Weekday => "weekday",
        By::Month => "month",
    }
}
fn valid(t: &Totals) -> bool {
    t.hours.is_finite()
        && (0.0..=u64::MAX as f64).contains(&t.hours)
        && t.success_rate
            .is_none_or(|s| s.is_finite() && (0.0..=1.0).contains(&s))
        && t.average_seconds
            .is_none_or(|s| s.is_finite() && (0.0..=MAX_SECONDS as f64).contains(&s))
        && t.estimated_weight_g
            .is_none_or(|g| g.is_finite() && (0.0..=u64::MAX as f64 * 1_000_000.0).contains(&g))
        && t.real_minus_estimated_seconds.is_finite()
        && t.real_minus_estimated_seconds.abs() <= u64::MAX as f64 * MAX_SECONDS as f64
}
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_BYTES
        && serde_json::from_slice::<Saved>(bytes).is_ok_and(|s| valid_archive(&s))
}
fn valid_archive(s: &Saved) -> bool {
    s.version == 1
        && s.groups.len() <= 5
        && valid(&s.totals)
        && s.groups
            .values()
            .all(|g| g.len() <= MAX_GROUPS + 1 && g.iter().all(|(k, t)| k.len() <= 256 && valid(t)))
}
async fn load(root: &Path) -> Result<Saved, Error> {
    let path = root.join("statistics.json");
    let file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Saved {
                version: 1,
                incomplete: tokio::fs::try_exists(root.join("statistics-recovery.json"))
                    .await
                    .map_err(|_| storage_error())?,
                ..Saved::default()
            })
        }
        Err(_) => return Err(storage_error()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| storage_error())?;
    let saved = (bytes.len() as u64 <= MAX_BYTES)
        .then(|| serde_json::from_slice::<Saved>(&bytes).ok())
        .flatten()
        .filter(valid_archive);
    if let Some(saved) = saved {
        return Ok(saved);
    }
    // The durable recovery marker survives a crash between quarantine and replacement.
    crate::safety::write_state(
        &root.join("statistics-recovery.json"),
        br#"{"incomplete":true}"#,
    )
    .await
    .map_err(|_| storage_error())?;
    // A unique name preserves older damaged copies. No damaged file prevents service startup.
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| storage_error())?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let backup = root.join(format!("statistics.damaged-{suffix}.json"));
    tokio::fs::rename(path, backup)
        .await
        .map_err(|_| storage_error())?;
    Ok(Saved {
        version: 1,
        incomplete: true,
        ..Saved::default()
    })
}
async fn save(root: &Path, saved: &Saved) -> Result<(), Error> {
    let bytes = serde_json::to_vec(saved).map_err(|_| storage_error())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(storage_error());
    }
    crate::safety::write_state(&root.join("statistics.json"), &bytes)
        .await
        .map_err(|_| storage_error())
}
/// Called only under the history lock. History still records new prints if saving fails.
pub(crate) async fn archive(root: &Path, record: &Record) -> Result<(), Error> {
    let mut saved = load(root).await?;
    let mut canonical = record.clone();
    crate::safety::reconcile_stop_receipts(root, std::slice::from_mut(&mut canonical)).await;
    accumulate(&mut saved, &canonical)?;
    save(root, &saved).await
}
fn accumulate(saved: &mut Saved, record: &Record) -> Result<(), Error> {
    let token = digest(record)?;
    if saved.last.as_ref() == Some(&token) {
        // A receipt can correct the terminal outcome between checkpoint and retry.
        if saved.last_outcome.as_deref() == Some("cancelled") && record.outcome == "stopped" {
            let correct = |t: &mut Totals| {
                t.cancelled = t.cancelled.saturating_sub(1);
                t.stopped = t.stopped.saturating_add(1);
            };
            correct(&mut saved.totals);
            let end = parse_time(&record.ended_at)
                .map_err(|_| storage_error())?
                .to_offset(UtcOffset::UTC);
            for by in [By::Printer, By::Material, By::File, By::Weekday, By::Month] {
                if let Some(groups) = saved.groups.get_mut(dimension(by)) {
                    if let Some(totals) = groups.get_mut(&group_key(record, by, end)) {
                        correct(totals);
                    } else if let Some(totals) = groups.get_mut("[other groups]") {
                        correct(totals);
                    }
                }
            }
            saved.last_outcome = Some("stopped".into());
        }
        return Ok(());
    }
    if record.outcome != "bed_clear" {
        let end = parse_time(&record.ended_at)
            .map_err(|_| storage_error())?
            .to_offset(UtcOffset::UTC);
        saved.totals.add(record);
        for by in [By::Printer, By::Material, By::File, By::Weekday, By::Month] {
            entry(
                saved.groups.entry(dimension(by).into()).or_default(),
                group_key(record, by, end),
            )
            .add(record);
        }
    }
    saved.last = Some(token);
    saved.last_outcome = Some(record.outcome.clone());
    Ok(())
}
/// Resume a byte- or count-based rotation after its last successful checkpoint.
/// The journal can still contain several already archived rows after an interrupted write.
pub(crate) async fn archive_prefix(
    root: &Path,
    records: &[Record],
    count: usize,
) -> Result<(), Error> {
    if records.len() > MAX_RECORDS {
        return Err(storage_error());
    }
    let mut saved = load(root).await?;
    let start = checkpoint_position(&saved, records)?.unwrap_or(0);
    let mut evicted: Vec<_> = records.iter().take(count).skip(start).cloned().collect();
    crate::safety::reconcile_stop_receipts(root, &mut evicted).await;
    for record in &evicted {
        accumulate(&mut saved, record)?;
    }
    // One bounded checkpoint for the entire prefix, before history replaces the journal.
    save(root, &saved).await
}

fn checkpoint_position(saved: &Saved, records: &[Record]) -> Result<Option<usize>, Error> {
    let Some(last) = &saved.last else {
        return Ok(None);
    };
    for (index, record) in records.iter().enumerate() {
        if &digest(record)? == last {
            return Ok(Some(index));
        }
    }
    Ok(None)
}
/// Unfiltered totals include the durable archive; date-filtered views use retained history
/// and explicitly disclose that limit. No network connections or printer actions.
pub async fn query(root: &Path, filter: &Filter, now: OffsetDateTime) -> Result<Report, Error> {
    filter.bounds()?;
    let _lock = crate::history::lock(root).await?;
    let mut saved = load(root).await?;
    // Persist the incomplete marker immediately, including after a read quarantines damage.
    if saved.incomplete {
        save(root, &saved).await?;
    }
    let mut records = crate::history::journal(root).await?;
    crate::safety::reconcile_stop_receipts(root, &mut records).await;
    // Include each retained row once even after a multi-row rotation was interrupted.
    if let Some(index) = checkpoint_position(&saved, &records)? {
        if let Some(record) = records.get(index) {
            if saved.last_outcome.as_deref() == Some("cancelled") && record.outcome == "stopped" {
                archive(root, record).await?;
                saved = load(root).await?;
            }
        }
        records = records.into_iter().skip(index.saturating_add(1)).collect();
    }
    let calculation_filter = filter.clone();
    let mut report =
        tokio::task::spawn_blocking(move || summarize(&records, &calculation_filter, now))
            .await
            .map_err(|_| storage_error())??;
    if filter.since.is_none() && filter.until.is_none() {
        report.totals.merge(&saved.totals);
        let mut groups: BTreeMap<_, _> = report
            .groups
            .into_iter()
            .map(|g| (g.key, g.totals))
            .collect();
        if let Some(old) = saved.groups.remove(dimension(filter.by)) {
            for (key, totals) in old {
                entry(&mut groups, key).merge(&totals);
            }
        }
        report.groups = groups
            .into_iter()
            .map(|(key, totals)| Group { key, totals })
            .collect();
    } else {
        report.notes.push("Date-filtered statistics cover the retained 10,000 history records only; older date ranges are not supported yet.".into());
    }
    if saved.incomplete {
        report.notes.push("A damaged statistics file was put aside. Older totals are incomplete; restore a valid backup to recover them.".into());
    }
    report.notes.push("Busy weeks cover retained history only. Groups beyond 4096 are combined as [other groups]; diagnostic groups beyond 4096 are omitted.".into());
    Ok(report)
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
