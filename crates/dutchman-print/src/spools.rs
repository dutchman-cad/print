//! Optional, person-maintained filament records. No printer I/O or safety locks.
use crate::backend::{Error, Estimate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::Path;

const MAX_BYTES: u64 = 4 << 20;
const MAX_SPOOLS: usize = 1000;
const MAX_COUNTED: usize = 20_000;
const MAX_TENTHS: u64 = 10_000_000; // One metric ton, expressed in tenths of a gram.
const STORAGE: &str = "Cannot update spools.json. Check the private data folder's permissions, free space and file contents; printer controls are unaffected.";
static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Loaded {
    pub printer: String,
    pub slot: u8,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Spool {
    pub id: String,
    pub name: String,
    pub material: String,
    pub color: Option<String>,
    pub left_tenths: u64,
    pub loaded: Option<Loaded>,
    #[serde(default)]
    pub estimated: bool,
    #[serde(default)]
    pub unaccounted_jobs: BTreeSet<String>,
}
#[derive(Default, Deserialize, Serialize)]
struct Saved {
    #[serde(default)]
    spools: Vec<Spool>,
    #[serde(default)]
    counted: BTreeSet<String>,
}
#[derive(Serialize)]
pub struct Report {
    pub spools: Vec<Spool>,
    pub warnings: Vec<String>,
}
/// One tool's estimate from comments, with zero-based slot numbers.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Filament {
    pub slot: u8,
    pub filament_g: Option<f64>,
    pub material: Option<String>,
}
/// Immutable preparation-time binding, retained with the review and in history.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Usage {
    pub spool: String,
    pub slot: u8,
    pub required_tenths: Option<u64>,
    pub note: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Change {
    List,
    Add {
        name: String,
        material: String,
        color: Option<String>,
        left: u64,
    },
    Set {
        id: String,
        left: u64,
    },
    Load {
        id: String,
        printer: String,
        slot: u8,
    },
    Unload {
        printer: String,
        slot: u8,
    },
    Remove {
        id: String,
    },
}
fn refused(message: &str) -> Error {
    Error::Refused(message.into())
}
fn storage(_: impl std::fmt::Display) -> Error {
    Error::Failed(STORAGE.into())
}
fn text(value: &str) -> Result<(), Error> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(refused("Use nonempty spool names, materials, colors and printer IDs of at most 256 bytes, without control characters."));
    }
    Ok(())
}
/// Exact decimal conversion for human input: no binary floating point arithmetic.
pub fn grams(value: &str) -> Result<u64, String> {
    let bad = || "Use a weight from 0 to 1000000 grams, with at most one decimal place.".to_owned();
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 1
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let whole: u64 = whole.parse().map_err(|_| bad())?;
    let fraction: u64 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().map_err(|_| bad())?
    };
    whole
        .checked_mul(10)
        .and_then(|n| n.checked_add(fraction))
        .filter(|n| *n <= MAX_TENTHS)
        .ok_or_else(bad)
}
pub fn weight(tenths: u64) -> String {
    if tenths.is_multiple_of(10) {
        (tenths / 10).to_string()
    } else {
        format!("{}.{:01}", tenths / 10, tenths % 10)
    }
}
fn tenths(grams: f64) -> Option<u64> {
    (grams.is_finite() && (0.0..=1_000_000.0).contains(&grams))
        .then(|| (grams * 10.0).round() as u64)
}
fn lock(root: &Path) -> Result<std::fs::File, Error> {
    for _ in 0..100 {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            options.share_mode(0);
        }
        match options.open(root.join("spools.lock")) {
            Ok(file) => {
                #[cfg(unix)]
                match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                {
                    Ok(()) => return Ok(file),
                    Err(e) if e == rustix::io::Errno::WOULDBLOCK => {}
                    Err(e) => return Err(storage(e)),
                }
                #[cfg(windows)]
                return Ok(file);
                #[cfg(not(any(unix, windows)))]
                return Err(storage("Unsupported spool locking"));
            }
            #[cfg(windows)]
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(e.raw_os_error(), Some(32 | 33)) => {}
            Err(e) => return Err(storage(e)),
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(refused(
        "Spool records are busy. Try the spool command again.",
    ))
}
fn valid(saved: &Saved) -> bool {
    let mut ids = BTreeSet::new();
    let mut slots = BTreeSet::new();
    saved.spools.len() <= MAX_SPOOLS
        && saved.counted.len() <= MAX_COUNTED
        && saved
            .counted
            .iter()
            .all(|id| crate::validate_job_id(id).is_ok())
        && saved.spools.iter().all(|s| {
            crate::validate_job_id(&s.id).is_ok()
                && ids.insert(&s.id)
                && text(&s.name).is_ok()
                && text(&s.material).is_ok()
                && s.color.as_deref().is_none_or(|c| text(c).is_ok())
                && s.left_tenths <= MAX_TENTHS
                && s.unaccounted_jobs.len() <= MAX_COUNTED
                && s.unaccounted_jobs
                    .iter()
                    .all(|id| saved.counted.contains(id))
                && s.loaded.as_ref().is_none_or(|l| {
                    l.slot < 16 && text(&l.printer).is_ok() && slots.insert((&l.printer, l.slot))
                })
        })
}
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_BYTES
        && serde_json::from_slice::<Saved>(bytes).is_ok_and(|saved| valid(&saved))
}
fn read(root: &Path) -> Result<(Saved, Vec<String>), Error> {
    let path = root.join("spools.json");
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Saved::default(), vec![]))
        }
        Err(e) => return Err(storage(e)),
    };
    // Never open a FIFO, device or symbolic link, even for an optional record.
    if !meta.is_file() {
        return Err(storage("Not a regular file"));
    }
    let parsed = if meta.len() <= MAX_BYTES {
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(storage)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.len() as u64 <= MAX_BYTES {
            serde_json::from_slice::<Saved>(&bytes).ok().filter(valid)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(saved) = parsed {
        return Ok((saved, vec![]));
    }
    let id = crate::new_job_id().map_err(storage)?;
    std::fs::rename(&path, root.join(format!("spools.damaged-{id}.json"))).map_err(storage)?;
    Ok((Saved::default(), vec!["spools.json was damaged or too large and was kept as spools.damaged-ID.json. Spool tracking is empty; restore a valid backup or add the spools again. Printing and history are unaffected.".into()]))
}
fn write(root: &Path, saved: &Saved) -> Result<(), Error> {
    let bytes = serde_json::to_string(saved).map_err(storage)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(storage("Size limit"));
    }
    let id = crate::new_job_id().map_err(storage)?;
    let path = root.join(format!("spools-{id}.pending"));
    crate::private_write::Pending::create(&path, &bytes)
        .map_err(storage)?
        .rename(&root.join("spools.json"))
        .map_err(storage)?;
    #[cfg(unix)]
    std::fs::File::open(root)
        .and_then(|f| f.sync_all())
        .map_err(storage)?;
    Ok(())
}
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let permit = WORKERS.acquire().await.map_err(storage)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(storage)?
}
fn count(
    saved: &mut Saved,
    records: &[crate::history::Record],
    warnings: &mut Vec<String>,
) -> bool {
    let mut changed = false;
    for record in records {
        let Some(id) = record
            .job_id
            .as_ref()
            .filter(|_| record.started_at.is_some())
        else {
            continue;
        };
        let Some(estimate) = &record.estimate else {
            continue;
        };
        if estimate.spools.is_empty()
            || estimate.spools.len() > 16
            || crate::validate_job_id(id).is_err()
            || saved.counted.contains(id)
        {
            continue;
        }
        if saved.counted.len() >= MAX_COUNTED {
            // A job that history no longer holds can't be counted again, so its ID may go.
            let held: BTreeSet<_> = records.iter().filter_map(|r| r.job_id.as_ref()).collect();
            for spool in &mut saved.spools {
                spool.unaccounted_jobs.retain(|id| held.contains(id));
            }
            saved.counted.retain(|id| held.contains(id));
        }
        if saved.counted.len() >= MAX_COUNTED {
            warnings.push("Spool accounting has reached 20000 jobs. No further deductions were made; set the remaining weights by hand and keep a backup.".into());
            break;
        }
        saved.counted.insert(id.clone());
        changed = true;
        for usage in &estimate.spools {
            let Some(spool) = saved.spools.iter_mut().find(|s| s.id == usage.spool) else {
                continue;
            };
            let used = usage
                .required_tenths
                .and_then(|full| match record.outcome.as_str() {
                    "done" => Some(full),
                    "stopped" | "cancelled" | "failed" => record
                        .progress
                        .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
                        .map(|p| (full as f64 * p).round() as u64),
                    _ => None,
                });
            if let Some(used) = used {
                spool.left_tenths = spool.left_tenths.saturating_sub(used);
                spool.estimated |= record.outcome != "done";
            } else {
                spool.unaccounted_jobs.insert(id.clone());
            }
        }
    }
    changed
}
/// Replays retained history under the same lock as manual edits; weight and counted IDs
/// are replaced atomically. It never touches a printer or the history writer's locks.
pub async fn change(root: &Path, change: Change) -> Result<Report, Error> {
    // Ordinary services remain opt-in: polling without a record creates no files.
    if matches!(change, Change::List)
        && tokio::fs::symlink_metadata(root.join("spools.json"))
            .await
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(Report {
            spools: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let records = crate::history::journal(root).await;
    let root = root.to_owned();
    blocking(move || {
        let _lock = lock(&root)?;
        let (mut saved, mut warnings) = read(&root)?;
        let accounted = match records {
            Ok(records) => count(&mut saved, &records, &mut warnings),
            Err(_) => { warnings.push("Cannot read history for spool accounting. No deductions were made; restore readable history before adjusting remaining weights.".into()); false }
        };
        // Persist accounting before a manual edit: its refusal must not lose a deduction.
        if accounted { write(&root, &saved)?; }
        let mut changed = false;
        match change {
            Change::List => {},
            Change::Add { name, material, color, left } => {
                text(&name)?; text(&material)?;
                if let Some(color) = &color { text(color)?; }
                check_weight(left)?;
                if saved.spools.len() >= MAX_SPOOLS { return Err(refused("Spool records are full. Remove an unused spool first.")); }
                saved.spools.push(Spool { id: crate::new_job_id().map_err(storage)?, name, material, color,
                    left_tenths: left, loaded: None, estimated: false, unaccounted_jobs: BTreeSet::new() });
                changed = true;
            }
            Change::Set { id, left } => {
                check_weight(left)?;
                let spool = find(&mut saved, &id)?;
                spool.left_tenths = left; spool.estimated = false; spool.unaccounted_jobs.clear(); changed = true;
            }
            Change::Load { id, printer, slot } => {
                text(&printer)?; check_slot(slot)?;
                find(&mut saved, &id)?;
                for spool in &mut saved.spools {
                    if spool.loaded.as_ref().is_some_and(|l| l.printer == printer && l.slot == slot) { spool.loaded = None; }
                }
                find(&mut saved, &id)?.loaded = Some(Loaded { printer, slot }); changed = true;
            }
            Change::Unload { printer, slot } => {
                text(&printer)?; check_slot(slot)?;
                for spool in &mut saved.spools {
                    if spool.loaded.as_ref().is_some_and(|l| l.printer == printer && l.slot == slot) { spool.loaded = None; changed = true; }
                }
            }
            Change::Remove { id } => { find(&mut saved, &id)?; saved.spools.retain(|s| s.id != id); changed = true; }
        }
        if changed { write(&root, &saved)?; }
        Ok(Report { spools: saved.spools, warnings })
    }).await
}
fn find<'a>(saved: &'a mut Saved, id: &str) -> Result<&'a mut Spool, Error> {
    saved
        .spools
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or_else(|| refused("Spool not found. Run spool list and use its ID."))
}
fn check_weight(left: u64) -> Result<(), Error> {
    if left > MAX_TENTHS {
        return Err(refused(
            "Use a weight from 0 to 1000000 grams, with at most one decimal place.",
        ));
    }
    Ok(())
}
fn check_slot(slot: u8) -> Result<(), Error> {
    if slot >= 16 {
        return Err(refused("Use a filament slot from 0 to 15."));
    }
    Ok(())
}
/// Optional read at preparation only. Failure leaves the ordinary estimate usable.
pub(crate) async fn review(root: &Path, printer: &str, estimate: &mut Estimate) {
    // Bound the whole optional read, including waiting for a spool worker.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        change(root, Change::List),
    )
    .await;
    match result {
        Ok(Ok(Report { spools, warnings })) => {
            for warning in warnings { log_line!("{warning}"); }
            let loaded: Vec<_> = spools.iter().filter(|s| s.loaded.as_ref().is_some_and(|l| l.printer == printer)).collect();
            for spool in &loaded {
                let Some(load) = &spool.loaded else { continue };
                let filament = estimate.filaments.iter().find(|f| f.slot == load.slot);
                let required = filament.and_then(|f| f.filament_g).or_else(|| {
                    (loaded.len() == 1 && load.slot == 0 && estimate.filaments.len() <= 1)
                        .then_some(estimate.filament_g).flatten()
                }).and_then(tenths);
                let mut notes = Vec::new();
                if let Some(required) = required.filter(|r| *r > spool.left_tenths) {
                    notes.push(format!("This print needs {} g. The spool \"{}\" has about {} g left. Change the spool or be ready to add filament.", weight(required), spool.name, weight(spool.left_tenths)));
                }
                if let Some(material) = filament.and_then(|f| f.material.as_deref()).filter(|m| !m.eq_ignore_ascii_case(&spool.material)) {
                    notes.push(format!("The file uses {material} in slot {}. The spool \"{}\" is {}. Check the material before printing.", load.slot, spool.name, spool.material));
                }
                estimate.spools.push(Usage { spool: spool.id.clone(), slot: load.slot, required_tenths: required, note: (!notes.is_empty()).then(|| notes.join(" ")) });
            }
            append_notes(estimate);
        }
        _ => log_line!("Cannot read spool records. Check spools.json in the private data folder; printing and history are unaffected."),
    }
}
pub(crate) fn append_notes(estimate: &mut Estimate) {
    for usage in &estimate.spools {
        if let Some(note) = &usage.note {
            let text = estimate.note.get_or_insert_default();
            if !text.contains(note) {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(note);
            }
        }
    }
}
/// Read the same bounded comment regions as the existing estimate parser.
pub(crate) fn comments(text: &str, estimate: &mut Estimate) {
    let mut weights: Vec<Option<f64>> = Vec::new();
    let mut materials: Vec<String> = Vec::new();
    for line in text
        .lines()
        .filter_map(|line| line.trim().strip_prefix(';'))
    {
        let Some((key, value)) = line.split_once('=').or_else(|| line.split_once(':')) else {
            continue;
        };
        match key.trim() {
            "filament used [g]" => {
                let values: Vec<_> = value.trim().split(',').take(17).collect();
                if values.len() <= 16 {
                    weights = values
                        .iter()
                        .map(|s| {
                            s.trim()
                                .parse::<f64>()
                                .ok()
                                .filter(|n| tenths(*n).is_some())
                        })
                        .collect();
                }
            }
            "filament_type" => {
                let values: Vec<_> = value.trim().split([';', ',']).take(17).collect();
                if values.len() <= 16
                    && values
                        .iter()
                        .all(|v| text_valid(v.trim().trim_matches('"')))
                {
                    materials = values
                        .iter()
                        .map(|v| v.trim().trim_matches('"').to_owned())
                        .collect();
                }
            }
            _ => {}
        }
    }
    estimate.filaments = (0..weights.len().max(materials.len()))
        .filter_map(|i| {
            Some(Filament {
                slot: u8::try_from(i).ok()?,
                filament_g: weights.get(i).copied().flatten(),
                material: materials.get(i).cloned(),
            })
        })
        .collect();
    // One filament of unnamed material says no more than the estimate's own weight.
    if matches!(estimate.filaments.as_slice(), [only] if only.material.is_none()) {
        estimate.filaments.clear();
    }
}
fn text_valid(value: &str) -> bool {
    text(value).is_ok()
}

/// Keep the durable binding without repeating long advisory messages in history.
pub(crate) fn history_estimate(estimate: &Estimate) -> Estimate {
    let mut saved = estimate.clone();
    for usage in &mut saved.spools {
        if let Some(note) = usage.note.take() {
            if let Some(text) = &mut saved.note {
                *text = text.replace(&note, "").trim().to_owned();
            }
        }
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spools_decimal_weights_are_checked_and_exact() {
        for (s, n) in [("0", 0), ("0.1", 1), ("750", 7500), ("1000000", MAX_TENTHS)] {
            assert_eq!(grams(s).unwrap(), n);
        }
        for s in [
            "-1",
            "NaN",
            "inf",
            "1.01",
            "1000000.1",
            "999999999999999999999999999999999999",
            "1e3",
            "",
            ".1",
        ] {
            assert!(grams(s).is_err(), "{s}");
        }
        assert_eq!(weight(1801), "180.1");
        assert!(tenths(f64::NAN).is_none());
    }
    #[test]
    fn spools_comment_lists_are_bounded_and_keep_slot_materials() {
        let mut e = Estimate::default();
        comments(
            "; filament used [g] = 2.1, 3.2\n; filament_type = PLA;PETG",
            &mut e,
        );
        assert_eq!(e.filaments.len(), 2);
        assert_eq!(e.filaments[1].material.as_deref(), Some("PETG"));
        assert_eq!(e.filaments[1].filament_g, Some(3.2));
        comments(
            &format!("; filament used [g] = {}", vec!["1"; 17].join(",")),
            &mut e,
        );
        assert!(e.filaments.is_empty());
    }
    #[tokio::test]
    async fn spools_unknown_fields_private_mode_and_counter_cap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let report = change(
            root,
            Change::Add {
                name: "PLA".into(),
                material: "PLA".into(),
                color: None,
                left: 1,
            },
        )
        .await
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(root.join("spools.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let mut value = serde_json::to_value(Saved {
            spools: report.spools,
            counted: BTreeSet::new(),
        })
        .unwrap();
        value["future"] = serde_json::json!({"ignored":true});
        std::fs::write(root.join("spools.json"), value.to_string()).unwrap();
        assert_eq!(change(root, Change::List).await.unwrap().spools.len(), 1);
        let (mut saved, _) = read(root).unwrap();
        saved.counted = (0..MAX_COUNTED).map(|i| format!("{i:032x}")).collect();
        let id = crate::new_job_id().unwrap();
        let record: crate::history::Record = serde_json::from_value(serde_json::json!({
            "printer":"demo","printer_kind":"simulated","job_id":id,"outcome":"done",
            "started_at":"2026-12-25T00:00:00Z","ended_at":"2026-12-25T00:01:00Z",
            "estimate":{"spools":[{"spool":saved.spools[0].id,"slot":0,"required_tenths":10}]}
        }))
        .unwrap();
        let mut warnings = Vec::new();
        // The full list only holds jobs that left history, so counting goes on.
        assert!(count(&mut saved, &[record], &mut warnings));
        assert_eq!(saved.spools[0].left_tenths, 0);
        assert!(warnings.is_empty());
        assert_eq!(saved.counted.len(), 1);
        saved.spools[0].left_tenths = 1;
        // Unknown outcomes do not subtract, and subtraction can never go below zero.
        saved.counted.clear();
        let record: crate::history::Record = serde_json::from_value(serde_json::json!({
            "printer":"demo","printer_kind":"simulated","job_id":id,"outcome":"done",
            "started_at":"2026-12-25T00:00:00Z","ended_at":"2026-12-25T00:01:00Z",
            "estimate":{"spools":[{"spool":saved.spools[0].id,"slot":0,"required_tenths":10}]}
        }))
        .unwrap();
        assert!(count(&mut saved, &[record], &mut warnings));
        assert_eq!(saved.spools[0].left_tenths, 0);
    }
}
