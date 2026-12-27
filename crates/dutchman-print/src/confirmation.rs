//! Single-use confirmations bound to fresh observations and the reviewed input.
use crate::backend::{Backend, Error, JobState, Printer, PrinterState};
use crate::safety::Safety;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::Mutex;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub action: String,
    pub printer: String,
    pub job: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Observation {
    #[serde(default)]
    pub slots: Vec<crate::slots::Slot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_path: Option<String>,
    pub state: PrinterState,
    pub detail: Option<String>,
    pub job_id: Option<String>,
    pub job_name: Option<String>,
    pub progress: Option<f64>,
    pub needs_clearing: Option<bool>,
}
impl Observation {
    /// Whether the printer is still in the situation the person confirmed. Start and clear
    /// need the same observation; pause, resume and cancel need the same state and job, since
    /// progress and temperatures move while a print runs and stopping it must stay possible.
    /// Stop needs only the same job: it may go from heating to printing, or pause, meanwhile.
    /// Whether that job is still live is checked again before anything is sent.
    fn matches(&self, confirmed: &Observation, action: &str) -> bool {
        match action {
            "pause" | "resume" | "cancel" | "stop" => {
                (action == "stop" || self.state == confirmed.state)
                    && self.job_id == confirmed.job_id
                    && self.job_name == confirmed.job_name
                    && self.job_path == confirmed.job_path
            }
            _ => self == confirmed,
        }
    }
}
impl From<Printer> for Observation {
    fn from(p: Printer) -> Self {
        Self {
            slots: crate::slots::binding(p.slots),
            job_path: p.job_path,
            state: p.state,
            detail: p.detail,
            job_id: p.job_id,
            job_name: p.job_name,
            progress: p.progress.map(|p| (p * 100.0).floor() / 100.0),
            needs_clearing: p.needs_clearing,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Challenge {
    pub id: String,
    #[serde(flatten)]
    pub intent: Intent,
    pub summary: String,
    pub observed: Observation,
    /// Unix seconds.
    pub expires_at: u64,
}
#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    challenge: Challenge,
    digest: Option<String>,
    used: bool,
    #[serde(skip)]
    restarted: bool,
    job_state: Option<JobState>,
}
#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    challenges: HashMap<String, Entry>,
    headers: HashMap<String, u64>,
}
pub struct Confirmations {
    ledger: Mutex<Option<Ledger>>,
    // Stop and cancel confirmations while the saved ones cannot be read. Never saved, so
    // the unreadable file stays as it is.
    unsaved: Mutex<Option<Ledger>>,
    path: Option<PathBuf>,
}
fn storage_error() -> Error {
    Error::Failed(
        "Cannot read confirmations.json. Check the private data folder and restore a valid backup."
            .into(),
    )
}
fn refused() -> Error {
    Error::NotSent("This confirmation is no longer available. Ask for a new confirmation.".into())
}
/// Stop and cancel must go out even when the data folder is full or read-only. Their
/// confirmations then stay single-use in memory. If the service restarts before one expires,
/// the worst case is that the same job is asked to stop again.
fn works_without_saving(action: &str) -> bool {
    matches!(action, "stop" | "cancel")
}
/// The hash of the job's reviewed file and filament slots, which a Start must match. Cancel names its job by id
/// and never reads the file, so a changed, deleted or unreachable file can't hold it up.
async fn reviewed_file(
    safety: &Safety,
    action: &str,
    job: Option<&str>,
) -> Result<Option<String>, Error> {
    if works_without_saving(action) {
        return Ok(None);
    }
    if action == "start" && safety.start_attempted(job).await {
        return Err(Error::Refused(
            "Start was already attempted. Read status to reconcile it; Start will not be repeated."
                .into(),
        ));
    }
    crate::slots::review_digest(safety, job, action)
        .await
        .map_err(|error| crate::printers::unsent_read(crate::printers::before_send(error)))
}
// Share disk decoding and restart invalidation with the fuzz target.
fn parse_ledger(bytes: &[u8], now: u64) -> Result<Ledger, Error> {
    if bytes.len() > 16 << 20 {
        return Err(storage_error());
    }
    let mut loaded: Ledger = serde_json::from_slice(bytes).map_err(|_| storage_error())?;
    for entry in loaded.challenges.values_mut() {
        entry.restarted |= !entry.used;
        entry.used = true;
    }
    for expiry in loaded.headers.values_mut() {
        *expiry = (*expiry).min(now.saturating_add(600));
    }
    Ok(loaded)
}

#[doc(hidden)]
pub fn fuzz_confirmations(bytes: &[u8]) {
    let _ = parse_ledger(bytes, 0);
    let _ = parse_ledger(bytes, u64::MAX);
}

impl Confirmations {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            ledger: Mutex::new(None),
            unsaved: Mutex::new(None),
            path,
        }
    }
    async fn load(&self, ledger: &mut Option<Ledger>) -> Result<(), Error> {
        if ledger.is_none() {
            *ledger = Some(if let Some(path) = &self.path {
                match crate::safety::read_state(path).await {
                    Ok(bytes) => {
                        let now =
                            crate::simulated::Clock::confirmation_now(&crate::simulated::WallClock);
                        parse_ledger(&bytes, now.as_secs())?
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
                    Err(_) => return Err(storage_error()),
                }
            } else {
                Ledger::default()
            });
        }
        if ledger
            .as_ref()
            .is_some_and(|l| l.challenges.len() > 10000 || l.headers.len() > 10000)
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
    /// Locks the confirmations to use for this action, and says whether to save them.
    async fn open(
        &self,
        action: &str,
        id: Option<&str>,
    ) -> Result<(tokio::sync::MutexGuard<'_, Option<Ledger>>, bool), Error> {
        if let Some(id) = id.filter(|_| works_without_saving(action)) {
            let unsaved = self.unsaved.lock().await;
            if unsaved
                .as_ref()
                .is_some_and(|ledger| ledger.challenges.contains_key(id))
            {
                return Ok((unsaved, false));
            }
        }
        let loading = async {
            let mut saved = self.ledger.lock().await;
            self.load(&mut saved).await.map(|()| saved)
        };
        let loaded = if id.is_none() && works_without_saving(action) {
            // A new Stop or Cancel confirmation need not wait for the disk.
            tokio::time::timeout(std::time::Duration::from_secs(1), loading)
                .await
                .unwrap_or(Err(Error::Unavailable))
        } else {
            loading.await
        };
        match loaded {
            Ok(saved) => Ok((saved, true)),
            Err(_) if works_without_saving(action) => {
                let mut unsaved = self.unsaved.lock().await;
                unsaved.get_or_insert_default();
                Ok((unsaved, false))
            }
            Err(error) => Err(error),
        }
    }
    async fn save(&self, ledger: &Ledger) -> Result<(), Error> {
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec(ledger).map_err(|_| Error::NotSaved)?;
            if bytes.len() > 16 << 20 {
                return Err(Error::NotSaved);
            }
            crate::safety::write_state(path, &bytes)
                .await
                .map_err(|_| Error::NotSaved)?;
        }
        Ok(())
    }
    pub async fn issue_with_clock(
        &self,
        safety: &Safety,
        intent: Intent,
        clock: &dyn crate::simulated::Clock,
        ttl: Duration,
    ) -> Result<Challenge, Error> {
        let mut challenge = self
            .issue(safety, intent, clock.confirmation_now(), ttl)
            .await?;
        // Unix time is for display only, never a lifetime or replay decision.
        challenge.expires_at = clock.now().saturating_add(ttl).as_secs();
        Ok(challenge)
    }
    pub async fn issue(
        &self,
        safety: &Safety,
        intent: Intent,
        now: Duration,
        ttl: Duration,
    ) -> Result<Challenge, Error> {
        if intent.printer.len() > 64
            || intent.job.as_ref().is_some_and(|j| j.len() > 64)
            || intent.action.len() > 6
        {
            return Err(refused());
        }
        safety.check_action(&intent.printer, &intent.action)?;
        let printer = if works_without_saving(&intent.action) {
            safety.control_printer(&intent.printer).await?
        } else {
            safety.printer(&intent.printer).await?
        };
        let job = if let Some(id) = &intent.job {
            let job = safety.job(id).await?;
            if job.printer != intent.printer {
                return Err(refused());
            }
            Some(job)
        } else {
            None
        };
        let possible = match intent.action.as_str() {
            "start" => {
                job.as_ref().is_some_and(|j| j.state == JobState::Ready)
                    && printer.state == PrinterState::Idle
                    // Terminal idle states may retain a historical identity. Native
                    // readiness is validated by review_action before issuing the challenge.
                    && printer.needs_clearing == Some(false)
            }
            "clear" => job.is_none() && printer.state == PrinterState::Idle,
            "cancel" => {
                job.as_ref().is_some_and(|j| {
                    matches!(
                        j.state,
                        JobState::Ready | JobState::Printing | JobState::Paused
                    )
                }) && printer.state != PrinterState::Offline
            }
            "stop" => {
                if job.is_none() && !printer.has_live_job() {
                    return Err(printer.nothing_to_stop());
                }
                job.is_none()
            }
            "pause" => job.is_none() && printer.state == PrinterState::Printing,
            "resume" => {
                job.is_none()
                    && printer.state == PrinterState::Paused
                    && printer.detail.as_deref().is_none_or(|s| {
                        matches!(
                            s.split("; ").next(),
                            Some("PAUSED" | "PAUSE" | "Paused" | "paused")
                        )
                    })
            }
            _ => false,
        };
        if !possible {
            if intent.action == "start" {
                if let Some(reason) = &printer.needs_clearing_reason {
                    return Err(Error::Refused(reason.clone()));
                }
                if let Some(detail) = printer.detail.as_deref().filter(|d| d.contains("HMS")) {
                    return Err(Error::Refused(format!(
                        "Resolve Bambu alerts before starting: {detail}."
                    )));
                }
            }
            return Err(Error::Refused(
                "This action is not possible now. Read fresh status and check bed clearance."
                    .into(),
            ));
        }
        safety
            .review_action(&intent.action, &intent.printer, intent.job.as_deref())
            .await?;
        let digest = reviewed_file(safety, &intent.action, intent.job.as_deref()).await?;
        if intent.action == "start" && digest.is_none() {
            return Err(Error::Refused(
                "This job has no saved review. Prepare and review the job again.".into(),
            ));
        }
        let action = match intent.action.as_str() {
            "start" => "Start printing",
            "cancel" => "Cancel printing",
            "stop" => "Stop printing",
            "pause" => "Pause printing",
            "resume" => "Resume printing",
            _ => "Acknowledge the checked, clear bed",
        };
        let unnamed = printer.job_name.as_deref().unwrap_or_default().is_empty();
        let name = job
            .as_ref()
            .map(|j| format!(" '{}'", j.name))
            .or_else(|| {
                (intent.action == "stop" && unnamed)
                    .then(|| " a job whose name is not known".to_owned())
            })
            .or_else(|| printer.job_name.as_ref().map(|n| format!(" '{n}'")))
            .unwrap_or_default();
        let detail = printer
            .detail
            .clone()
            .unwrap_or_else(|| printer.state.to_string());
        let bed = if intent.action == "stop" {
            ""
        } else if printer.needs_clearing == Some(false) {
            ", bed clear"
        } else {
            ", bed clearance required"
        };
        // The file and the printer say what is meant. The job's id, its progress, and all else that
        // was read are compared through `observed`; only a job without a name is told by its id.
        let live = printer
            .job_id
            .as_ref()
            .filter(|_| job.is_none() && unnamed)
            .map(|id| format!(", job {id}"))
            .unwrap_or_default();
        let file_path = printer
            .job_path
            .as_ref()
            .map(|path| format!(", file {path}"))
            .unwrap_or_default();
        // A ready job may still be printing after a start whose reply was lost. Only a job that was
        // never sent is nothing but a file to discard.
        let unsent = match &intent.job {
            Some(id)
                if intent.action == "cancel"
                    && job.as_ref().is_some_and(|j| j.state == JobState::Ready) =>
            {
                safety
                    .waiting_jobs(&[id.as_str()])
                    .await
                    .is_ok_and(|waiting| waiting.contains_key(id))
            }
            _ => false,
        };
        // Advisory care reads belong only to Start's review, never Stop or Cancel.
        let mut job = job;
        if intent.action == "start" {
            if let (Some(root), Some(job)) = (safety.care_root(), job.as_mut()) {
                crate::care::review(root, &job.printer, &mut job.estimate).await;
            }
        }
        // Only Start prints the model, so only its question states what was assumed about it.
        let note = job
            .as_ref()
            .filter(|_| intent.action == "start")
            .and_then(|job| job.estimate.note.as_ref())
            .map(|note| format!(" {note}"))
            .unwrap_or_default();
        let challenge = Challenge {
            id: crate::new_job_id().map_err(Error::Failed)?,
            summary: if intent.action == "clear" {
                format!(
                    "Have you checked that the bed on {} is clear? ({detail}{live}{file_path})",
                    printer.name
                )
            } else if unsent {
                format!(
                    "Discard the file{name}, prepared for {}? It has not been started.",
                    printer.name
                )
            } else {
                format!(
                    "{action}{name} on {} ({detail}{bed}{live}{file_path})?{note}",
                    printer.name
                )
            },
            observed: printer.into(),
            intent,
            expires_at: now.saturating_add(ttl).as_secs(),
        };
        let (mut guard, keep) = self.open(&challenge.intent.action, None).await?;
        let ledger = guard.as_mut().ok_or(Error::Unavailable)?;
        ledger
            .challenges
            .retain(|_, e| e.challenge.expires_at > now.as_secs());
        ledger.headers.retain(|_, expiry| *expiry > now.as_secs());
        if ledger.challenges.len() >= 10000 {
            return Err(Error::Unavailable);
        }
        ledger.challenges.insert(
            challenge.id.clone(),
            Entry {
                challenge: challenge.clone(),
                digest,
                used: false,
                restarted: false,
                job_state: job.as_ref().map(|j| j.state),
            },
        );
        let saved = if !keep {
            Ok(())
        } else if works_without_saving(&challenge.intent.action) {
            // Consume in memory under the ledger lock even when storage stalls.
            tokio::time::timeout(Duration::from_millis(250), self.save(ledger))
                .await
                .unwrap_or(Err(Error::NotSaved))
        } else {
            self.save(ledger).await
        };
        if !works_without_saving(&challenge.intent.action) {
            saved?;
        }
        Ok(challenge)
    }
    pub async fn consume(
        &self,
        safety: &Safety,
        id: &str,
        intent: &Intent,
        header: Option<&str>,
        now: Duration,
    ) -> Result<Observation, Error> {
        if intent.action == "start" && safety.start_attempted(intent.job.as_deref()).await {
            return Err(Error::Refused("Start was already attempted. Read status to reconcile it; Start will not be repeated.".into()));
        }
        safety.check_action(&intent.printer, &intent.action)?;
        let started = std::time::Instant::now();
        let (guard, _) = self.open(&intent.action, Some(id)).await?;
        let ledger = guard.as_ref().ok_or(Error::Unavailable)?;
        let entry = ledger.challenges.get(id).ok_or_else(refused)?.clone();
        if entry.restarted {
            return Err(Error::NotSent(
                "The service restarted. Ask for a new confirmation.".into(),
            ));
        }
        if entry.used
            || entry.challenge.expires_at <= now.as_secs()
            || entry.challenge.intent.action != intent.action
            || entry.challenge.intent.printer != intent.printer
            || entry.challenge.intent.job != intent.job
        {
            return Err(refused());
        }
        let header_hash = header.map(|h| crate::safety::hash(h.as_bytes()));
        if header_hash.as_ref().is_some_and(|h| {
            ledger
                .headers
                .get(h)
                .is_some_and(|expiry| *expiry > now.as_secs())
        }) {
            return Err(refused());
        }
        if ledger.headers.len() >= 10000 {
            return Err(Error::Unavailable);
        }
        drop(guard);
        let job_state = if let Some(id) = &intent.job {
            Some(
                safety
                    .job(id)
                    .await
                    .map_err(crate::printers::unsent_read)?
                    .state,
            )
        } else {
            None
        };
        // Nothing has been sent yet, so a read that fails here is a refusal to send.
        let observed: Observation = if works_without_saving(&intent.action) {
            safety.control_printer(&intent.printer).await
        } else {
            safety.printer(&intent.printer).await
        }
        .map_err(crate::printers::unsent_read)?
        .into();
        let digest = reviewed_file(safety, &intent.action, intent.job.as_deref()).await?;
        if !observed.matches(&entry.challenge.observed, &intent.action)
            // A Cancel confirmed before an update can still carry the file's hash.
            || (!works_without_saving(&intent.action) && digest != entry.digest)
            || job_state != entry.job_state
        {
            return Err(Error::NotSent(
                "The printer changed since you confirmed. Ask for a new confirmation.".into(),
            ));
        }
        let expiry = entry.challenge.expires_at;
        if now.saturating_add(started.elapsed()).as_secs() >= expiry {
            return Err(refused());
        }
        // Network reads above never hold the shared ledger. Recheck single-use state
        // atomically before consuming the challenge and header.
        let (mut guard, keep) = self.open(&intent.action, Some(id)).await?;
        let ledger = guard.as_mut().ok_or(Error::Unavailable)?;
        if now.saturating_add(started.elapsed()).as_secs() >= expiry
            || ledger.challenges.get(id).is_none_or(|entry| entry.used)
            || header_hash.as_ref().is_some_and(|h| {
                ledger
                    .headers
                    .get(h)
                    .is_some_and(|until| *until > now.as_secs())
            })
        {
            return Err(refused());
        }
        if ledger.headers.len() >= 10000 {
            return Err(Error::Unavailable);
        }
        let entry = ledger.challenges.get_mut(id).ok_or_else(refused)?;
        entry.used = true;
        if let Some(hash) = header_hash {
            ledger
                .headers
                .insert(hash, now.as_secs().saturating_add(600).max(expiry));
        }
        let saved = if !keep {
            Ok(())
        } else if works_without_saving(&intent.action) {
            tokio::time::timeout(Duration::from_millis(250), self.save(ledger))
                .await
                .unwrap_or(Err(Error::NotSaved))
        } else {
            self.save(ledger).await
        };
        if !works_without_saving(&intent.action) {
            saved?;
        }
        Ok(observed)
    }
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let _ = serde_json::from_slice::<Ledger>(data);
    let _ = serde_json::from_slice::<Intent>(data);
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    fn intent() -> Intent {
        Intent {
            action: "clear".into(),
            printer: "p".into(),
            job: None,
        }
    }
    fn safety() -> Safety {
        Safety::new(std::sync::Arc::new(crate::backend::coverage_tests::Bare))
    }
    fn entry() -> Entry {
        Entry {
            challenge: Challenge {
                id: "review".into(),
                intent: intent(),
                summary: "Clear bed".into(),
                observed: {
                    let mut printer = crate::backend::coverage_tests::printer();
                    printer.needs_clearing = Some(true);
                    printer.into()
                },
                expires_at: 100,
            },
            digest: None,
            used: false,
            restarted: false,
            job_state: None,
        }
    }
    #[test]
    fn fuzz_ledger_damage_and_restart() {
        for bytes in [
            b"".as_slice(),
            b"{",
            b"null",
            b"[]",
            br#"{"challenges":{},"headers":{"x":-1}}"#,
        ] {
            fuzz_confirmations(bytes);
            assert!(parse_ledger(bytes, 0).is_err());
        }
        let mut ledger = Ledger::default();
        ledger.challenges.insert("fresh".into(), entry());
        let mut used = entry();
        used.used = true;
        ledger.challenges.insert("used".into(), used);
        ledger.headers.insert("header".into(), u64::MAX);
        let mut value = serde_json::to_value(ledger).unwrap();
        value["future"] = serde_json::json!(true);
        let bytes = serde_json::to_vec(&value).unwrap();
        fuzz_confirmations(&bytes);
        for now in [0, u64::MAX] {
            let loaded = parse_ledger(&bytes, now).unwrap();
            assert!(loaded.challenges.values().all(|e| e.used));
            assert!(loaded.challenges.get("fresh").unwrap().restarted);
            assert!(!loaded.challenges.get("used").unwrap().restarted);
            assert_eq!(loaded.headers.get("header"), Some(&now.saturating_add(600)));
        }
        assert!(parse_ledger(&vec![b' '; (16 << 20) + 1], 0).is_err());
    }

    #[test]
    fn observation_floors_progress_to_two_decimals() {
        for (progress, expected) in [(0.12345, 0.12), (0.98765, 0.98), (1.0, 1.0)] {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.progress = Some(progress);
            assert_eq!(Observation::from(printer).progress, Some(expected));
        }
    }

    #[tokio::test]
    async fn load_accepts_exact_capacity_and_refuses_one_over() {
        for challenges in [true, false] {
            for count in [10000, 10001] {
                let mut ledger = Ledger::default();
                for n in 0..count {
                    if challenges {
                        ledger.challenges.insert(n.to_string(), entry());
                    } else {
                        ledger.headers.insert(n.to_string(), 100);
                    }
                }
                let result = Confirmations::new(None).load(&mut Some(ledger)).await;
                if count == 10000 {
                    assert!(result.is_ok());
                } else {
                    assert!(matches!(result, Err(Error::Unavailable)));
                }
            }
        }
    }

    #[tokio::test]
    async fn save_accepts_exact_byte_limit_and_refuses_one_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.json");
        let c = Confirmations::new(Some(path.clone()));
        let mut ledger = Ledger::default();
        let mut e = entry();
        e.challenge.summary.clear();
        ledger.challenges.insert("review".into(), e);
        let overhead = serde_json::to_vec(&ledger).unwrap().len();
        ledger
            .challenges
            .get_mut("review")
            .unwrap()
            .challenge
            .summary = "x".repeat((16 << 20) - overhead);
        assert_eq!(serde_json::to_vec(&ledger).unwrap().len(), 16 << 20);
        c.save(&ledger).await.unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert_eq!(saved.len(), 16 << 20);
        let decoded: Ledger = serde_json::from_slice(&saved).unwrap();
        assert_eq!(decoded.challenges.len(), 1);
        ledger
            .challenges
            .get_mut("review")
            .unwrap()
            .challenge
            .summary
            .push('x');
        assert_eq!(serde_json::to_vec(&ledger).unwrap().len(), (16 << 20) + 1);
        assert!(matches!(c.save(&ledger).await, Err(Error::NotSaved)));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
    }

    #[tokio::test]
    async fn intent_byte_limits_accept_boundary_before_action_validation() {
        let safety = safety();
        for (input, expected) in [
            (
                // The test backend reports every printer unavailable, so reaching it
                // proves the 64-byte id passed the length check.
                Intent {
                    printer: "p".repeat(64),
                    ..intent()
                },
                Error::Unavailable.to_string(),
            ),
            (
                Intent {
                    printer: "p".repeat(65),
                    ..intent()
                },
                refused().to_string(),
            ),
            (
                Intent {
                    job: Some("j".repeat(64)),
                    ..intent()
                },
                "This action is not possible now. Read fresh status and check bed clearance."
                    .into(),
            ),
            (
                Intent {
                    job: Some("j".repeat(65)),
                    ..intent()
                },
                refused().to_string(),
            ),
            (
                Intent {
                    action: "unknown".into(),
                    ..intent()
                },
                refused().to_string(),
            ),
        ] {
            let c = Confirmations::new(None);
            assert_eq!(
                c.issue(&safety, input, Duration::ZERO, Duration::from_secs(60))
                    .await
                    .unwrap_err()
                    .to_string(),
                expected
            );
            assert!(c.ledger.lock().await.is_none());
        }
        let c = Confirmations::new(None);
        let input = Intent {
            action: "cancel".into(),
            job: Some("j".repeat(64)),
            ..intent()
        };
        let challenge = c
            .issue(&safety, input, Duration::ZERO, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(challenge.intent.action.len(), 6);
        assert_eq!(c.ledger.lock().await.as_ref().unwrap().challenges.len(), 1);
    }

    // A telemetry-only fixture: every machine action delegates to Bare's refusal.
    pub(super) struct Telemetry(
        pub(super) Printer,
        pub(super) Option<(std::sync::Arc<Confirmations>, u64)>,
    );
    impl Backend for Telemetry {
        fn bed_ready(&self, _: &str, _: Option<&str>) -> bool {
            self.0.needs_clearing == Some(false)
        }
        fn printers(&self) -> crate::backend::Reply<'_, Vec<Printer>> {
            Box::pin(async {
                if let Some((c, mode)) = &self.1 {
                    let mut guard = c.ledger.lock().await;
                    let ledger = guard.as_mut().unwrap();
                    if *mode == u64::MAX - 1 {
                        drop(guard);
                        tokio::time::sleep(Duration::from_millis(1100)).await;
                        return Ok(vec![self.0.clone()]);
                    } else if *mode == u64::MAX - 2 {
                        for n in 0..10000 {
                            ledger.headers.insert(format!("concurrent-{n}"), 1000);
                        }
                    } else if *mode == u64::MAX {
                        ledger.challenges.get_mut("review").unwrap().used = true;
                    } else {
                        ledger.headers.insert(crate::safety::hash(b"header"), *mode);
                    }
                }
                Ok(vec![self.0.clone()])
            })
        }
        fn prepare<'a>(
            &'a self,
            id: &'a str,
            path: &'a std::path::Path,
            printer: &'a str,
            options: crate::backend::Options,
        ) -> crate::backend::Reply<'a, crate::backend::Estimate> {
            crate::backend::coverage_tests::Bare.prepare(id, path, printer, options)
        }
        fn start<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            crate::backend::coverage_tests::Bare.start(id)
        }
        fn cancel<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            crate::backend::coverage_tests::Bare.cancel(id)
        }
        fn pause<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            crate::backend::coverage_tests::Bare.pause(id)
        }
        fn resume<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            crate::backend::coverage_tests::Bare.resume(id)
        }
        fn job<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            crate::backend::coverage_tests::Bare.job(id)
        }
        fn forget<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, ()> {
            crate::backend::coverage_tests::Bare.forget(id)
        }
    }

    #[tokio::test]
    async fn clear_and_stop_require_every_precondition() {
        // Exercise each side of the conjunctions independently, including missing identity.
        for (action, state, job, identity, name) in [
            ("clear", PrinterState::Printing, None, None, None),
            ("clear", PrinterState::Idle, Some("job"), None, None),
            (
                "stop",
                PrinterState::Printing,
                Some("job"),
                Some("live"),
                Some("Part"),
            ),
            ("stop", PrinterState::Printing, None, None, Some("Part")),
            ("stop", PrinterState::Idle, None, Some("live"), Some("Part")),
        ] {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.state = state;
            printer.job_id = identity.map(str::to_owned);
            printer.job_name = name.map(str::to_owned);
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
            let c = Confirmations::new(None);
            let input = Intent {
                action: action.into(),
                job: job.map(str::to_owned),
                ..intent()
            };
            assert_eq!(
                c.issue(&safety, input, Duration::ZERO, Duration::from_secs(60))
                    .await
                    .unwrap_err()
                    .to_string(),
                match (action, job, identity) {
                    ("stop", None, None) => NO_IDENTITY,
                    ("stop", None, Some(_)) => NO_JOB,
                    _ => "This action is not possible now. Read fresh status and check bed clearance.",
                },
                "{action}, {state}, {job:?}, {identity:?}, {name:?}"
            );
            assert!(c.ledger.lock().await.is_none());
        }
    }

    async fn review(printer: Printer, action: &str) -> Result<Challenge, Error> {
        let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
        let c = Confirmations::new(None);
        let input = Intent {
            action: action.into(),
            ..intent()
        };
        let result = c
            .issue(&safety, input, Duration::ZERO, Duration::from_secs(60))
            .await;
        assert_eq!(c.ledger.lock().await.is_some(), result.is_ok());
        result
    }
    const NO_JOB: &str = "No print job is running on this printer. Nothing was sent.";
    const NO_IDENTITY: &str = "This printer does not say which job is running, if any. Nothing was sent; if it is printing, stop it with its own controls.";
    const NOT_READ: &str = "The printer is offline, so Print cannot read whether a job is running. Nothing was sent; stop it with the printer's own controls.";

    #[tokio::test]
    async fn stop_review_needs_a_live_job_id_but_not_a_name() {
        use PrinterState::*;
        for state in [Idle, Printing, Paused, Attention, Busy, Error, Offline] {
            for id in [None, Some("live")] {
                for name in [None, Some(""), Some("Part")] {
                    let mut printer = crate::backend::coverage_tests::printer();
                    printer.state = state;
                    printer.job_id = id.map(str::to_owned);
                    printer.job_name = name.map(str::to_owned);
                    let result = review(printer, "stop").await;
                    let case = format!("{state}, {id:?}, {name:?}");
                    let refusal = match (state, id) {
                        (Offline, _) => NOT_READ,
                        (Idle, _) => NO_JOB,
                        (_, None) => NO_IDENTITY,
                        _ => {
                            let named = if name == Some("Part") {
                                "'Part'"
                            } else {
                                "a job whose name is not known"
                            };
                            let id = if name == Some("Part") {
                                ""
                            } else {
                                ", job live"
                            };
                            assert_eq!(
                                result.unwrap().summary,
                                format!("Stop printing {named} on Printer ({state}{id})?"),
                                "{case}"
                            );
                            continue;
                        }
                    };
                    match result {
                        Err(super::Error::NotSent(message)) => {
                            assert_eq!(message, refusal, "{case}")
                        }
                        other => panic!("{case}: {other:?}"),
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn stop_review_ignores_the_identity_of_an_ended_job() {
        for (state, detail) in [
            (PrinterState::Error, "FINISH; HMS 0300-0100-0001-0001"),
            (PrinterState::Error, "FAILED"),
            (PrinterState::Error, "COMPLETED; Error 3: synthetic"),
            (PrinterState::Error, "halted"),
            (PrinterState::Busy, "FILE_TRANSFERRING; box 25 °C"),
        ] {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.state = state;
            printer.detail = Some(detail.into());
            printer.job_id = Some("last".into());
            let error = review(printer, "stop").await.unwrap_err();
            assert!(
                matches!(error, Error::NotSent(ref m) if m == NO_JOB),
                "{detail}"
            );
        }
    }

    #[tokio::test]
    async fn busy_and_error_open_no_other_action() {
        for state in [PrinterState::Busy, PrinterState::Error] {
            for action in ["start", "pause", "resume", "clear"] {
                let mut printer = crate::backend::coverage_tests::printer();
                printer.state = state;
                printer.job_id = Some("live".into());
                printer.job_name = Some("Part".into());
                printer.needs_clearing = Some(false);
                assert_eq!(
                    review(printer, action).await.unwrap_err().to_string(),
                    "This action is not possible now. Read fresh status and check bed clearance.",
                    "{action}, {state}"
                );
            }
        }
    }

    #[tokio::test]
    async fn busy_stop_is_refused_when_the_job_changed_after_review() {
        let mut printer = crate::backend::coverage_tests::printer();
        printer.state = PrinterState::Busy;
        printer.job_id = Some("live".into());
        printer.job_name = None;
        let input = Intent {
            action: "stop".into(),
            ..intent()
        };
        for change in ["none", "id", "name", "gone"] {
            let c = Confirmations::new(None);
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer.clone(), None)));
            let challenge = c
                .issue(
                    &safety,
                    input.clone(),
                    Duration::ZERO,
                    Duration::from_secs(60),
                )
                .await
                .unwrap();
            let mut now = printer.clone();
            match change {
                "id" => now.job_id = Some("next".into()),
                "name" => now.job_name = Some("Next".into()),
                "gone" => now.job_id = None,
                _ => {}
            }
            let safety = Safety::new(std::sync::Arc::new(Telemetry(now, None)));
            let result = c
                .consume(&safety, &challenge.id, &input, None, Duration::ZERO)
                .await;
            if change == "none" {
                assert_eq!(result.unwrap().job_id.as_deref(), Some("live"));
                // One confirmation sends one Stop.
                assert!(matches!(
                    c.consume(&safety, &challenge.id, &input, None, Duration::ZERO)
                        .await,
                    Err(Error::NotSent(_))
                ));
            } else {
                assert!(matches!(result, Err(Error::NotSent(_))), "{change}");
            }
        }
    }

    #[tokio::test]
    async fn only_stop_survives_a_state_change_of_the_same_job() {
        use PrinterState::*;
        for (action, before, after) in [
            ("stop", Busy, Printing),
            ("stop", Printing, Paused),
            ("stop", Printing, Error),
            ("pause", Printing, Busy),
            ("resume", Paused, Printing),
        ] {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.state = before;
            printer.job_id = Some("live".into());
            printer.job_name = Some("Part".into());
            let input = Intent {
                action: action.into(),
                ..intent()
            };
            let c = Confirmations::new(None);
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer.clone(), None)));
            let challenge = c
                .issue(
                    &safety,
                    input.clone(),
                    Duration::ZERO,
                    Duration::from_secs(60),
                )
                .await
                .unwrap();
            printer.state = after;
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
            let result = c
                .consume(&safety, &challenge.id, &input, None, Duration::ZERO)
                .await;
            if action == "stop" {
                assert_eq!(result.unwrap().state, after, "{before} to {after}");
            } else {
                assert!(
                    matches!(result, Err(super::Error::NotSent(_))),
                    "{action}, {before} to {after}"
                );
            }
        }
    }

    #[tokio::test]
    async fn issue_refuses_job_owned_by_a_different_printer() {
        let c = Confirmations::new(None);
        let input = Intent {
            action: "start".into(),
            job: Some("profiled".into()),
            ..intent()
        };
        assert_eq!(
            c.issue(&safety(), input, Duration::ZERO, Duration::from_secs(60))
                .await
                .unwrap_err()
                .to_string(),
            refused().to_string()
        );
        assert!(c.ledger.lock().await.is_none());
    }
    #[tokio::test]
    async fn issue_refuses_full_live_challenge_ledger_without_replacing_entries() {
        let c = Confirmations::new(None);
        let mut ledger = Ledger::default();
        for n in 0..10000 {
            ledger.challenges.insert(n.to_string(), entry());
        }
        *c.ledger.lock().await = Some(ledger);
        assert!(matches!(
            c.issue(&safety(), intent(), Duration::ZERO, Duration::from_secs(60))
                .await,
            Err(Error::Unavailable)
        ));
        assert_eq!(
            c.ledger.lock().await.as_ref().unwrap().challenges.len(),
            10000
        );
    }
    #[tokio::test]
    async fn ledger_refuses_unreadable_oversized_and_unwritable_state() {
        let dir = tempfile::tempdir().unwrap();
        let c = Confirmations::new(Some(dir.path().to_owned()));
        assert_eq!(
            c.load(&mut None).await.unwrap_err().to_string(),
            storage_error().to_string()
        );
        let c = Confirmations::new(None);
        let mut ledger = Ledger::default();
        for n in 0..10001 {
            ledger.headers.insert(n.to_string(), 100);
        }
        assert!(matches!(
            c.load(&mut Some(ledger)).await,
            Err(Error::Unavailable)
        ));
        let c = Confirmations::new(Some(dir.path().join("missing").join("ledger.json")));
        // A regular file as the parent forces persistence failure on every platform.
        std::fs::write(dir.path().join("missing"), b"file").unwrap();
        assert!(matches!(
            c.save(&Ledger::default()).await,
            Err(Error::NotSaved)
        ));
        let c = Confirmations::new(Some(dir.path().join("ledger.json")));
        let mut ledger = Ledger::default();
        let mut e = entry();
        e.challenge.summary = "x".repeat(16 << 20);
        ledger.challenges.insert("review".into(), e);
        assert!(matches!(c.save(&ledger).await, Err(Error::NotSaved)));
        assert!(!dir.path().join("ledger.json").exists());
    }
    #[tokio::test]
    async fn oversized_intent_and_mismatched_printer_are_refused() {
        let c = Confirmations::new(None);
        let safety = safety();
        for input in [
            Intent {
                printer: "p".repeat(65),
                ..intent()
            },
            Intent {
                job: Some("j".repeat(65)),
                ..intent()
            },
            Intent {
                action: "unknown".into(),
                ..intent()
            },
        ] {
            assert_eq!(
                c.issue(&safety, input, Duration::ZERO, Duration::from_secs(60))
                    .await
                    .unwrap_err()
                    .to_string(),
                refused().to_string()
            );
        }
    }
    #[tokio::test]
    async fn consume_refuses_reused_headers_and_header_capacity() {
        let c = Confirmations::new(None);
        let safety = safety();
        let mut ledger = Ledger::default();
        ledger.challenges.insert("review".into(), entry());
        let header = format!("synthetic-{}", std::process::id());
        ledger
            .headers
            .insert(crate::safety::hash(header.as_bytes()), 100);
        *c.ledger.lock().await = Some(ledger);
        assert_eq!(
            c.consume(&safety, "review", &intent(), Some(&header), Duration::ZERO)
                .await
                .unwrap_err()
                .to_string(),
            refused().to_string()
        );
        let mut guard = c.ledger.lock().await;
        let ledger = guard.as_mut().unwrap();
        ledger.headers.clear();
        for n in 0..10000 {
            ledger.headers.insert(n.to_string(), 100);
        }
        drop(guard);
        assert!(matches!(
            c.consume(&safety, "review", &intent(), None, Duration::ZERO)
                .await,
            Err(Error::Unavailable)
        ));
        assert!(!c.ledger.lock().await.as_ref().unwrap().challenges["review"].used);
    }
    async fn seeded(c: &Confirmations, e: Entry) {
        let mut ledger = Ledger::default();
        ledger.challenges.insert("review".into(), e);
        *c.ledger.lock().await = Some(ledger);
    }

    async fn snapshot(c: &Confirmations) -> Vec<u8> {
        serde_json::to_vec(c.ledger.lock().await.as_ref().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn consume_rejects_each_binding_independently_without_writes() {
        for field in 0..5 {
            let c = Confirmations::new(None);
            let mut e = entry();
            match field {
                0 => e.used = true,
                1 => e.challenge.expires_at = 10,
                2 => e.challenge.intent.action = "pause".into(),
                3 => e.challenge.intent.printer = "other".into(),
                _ => e.challenge.intent.job = Some("other".into()),
            }
            seeded(&c, e).await;
            let before = snapshot(&c).await;
            assert_eq!(
                c.consume(
                    &safety(),
                    "review",
                    &intent(),
                    Some("header"),
                    Duration::from_secs(10)
                )
                .await
                .unwrap_err()
                .to_string(),
                refused().to_string()
            );
            assert_eq!(snapshot(&c).await, before, "binding {field}");
        }
    }

    #[tokio::test]
    async fn consume_rejects_each_changed_observation_without_writes() {
        for field in 0..3 {
            let c = Confirmations::new(None);
            let mut e = entry();
            match field {
                0 => e.challenge.observed.detail = Some("changed".into()),
                1 => e.digest = Some("changed".into()),
                _ => e.job_state = Some(JobState::Ready),
            }
            seeded(&c, e).await;
            let before = snapshot(&c).await;
            assert_eq!(
                c.consume(
                    &safety(),
                    "review",
                    &intent(),
                    Some("header"),
                    Duration::from_secs(10)
                )
                .await
                .unwrap_err()
                .to_string(),
                "The printer changed since you confirmed. Ask for a new confirmation."
            );
            assert_eq!(snapshot(&c).await, before);
        }
    }

    #[tokio::test]
    async fn issue_prunes_only_expired_challenges_and_headers() {
        for expiry in [9, 10, 11] {
            let c = Confirmations::new(None);
            let mut e = entry();
            e.challenge.expires_at = expiry;
            seeded(&c, e).await;
            c.ledger
                .lock()
                .await
                .as_mut()
                .unwrap()
                .headers
                .insert("old".into(), expiry);
            c.issue(
                &safety(),
                intent(),
                Duration::from_secs(10),
                Duration::from_secs(60),
            )
            .await
            .unwrap();
            let guard = c.ledger.lock().await;
            let ledger = guard.as_ref().unwrap();
            assert_eq!(ledger.challenges.contains_key("review"), expiry > 10);
            assert_eq!(ledger.headers.contains_key("old"), expiry > 10);
        }
    }

    #[tokio::test]
    async fn consume_header_expiry_boundary_before_and_after_telemetry() {
        for race in [false, true] {
            for expiry in [9, 10, 11] {
                let c = std::sync::Arc::new(Confirmations::new(None));
                seeded(&c, entry()).await;
                let safety = if race {
                    Safety::new(std::sync::Arc::new(Telemetry(
                        race_printer(),
                        Some((c.clone(), expiry)),
                    )))
                } else {
                    c.ledger
                        .lock()
                        .await
                        .as_mut()
                        .unwrap()
                        .headers
                        .insert(crate::safety::hash(b"header"), expiry);
                    safety()
                };
                let result = c
                    .consume(
                        &safety,
                        "review",
                        &intent(),
                        Some("header"),
                        Duration::from_secs(10),
                    )
                    .await;
                if expiry > 10 {
                    assert_eq!(result.unwrap_err().to_string(), refused().to_string());
                    let guard = c.ledger.lock().await;
                    let ledger = guard.as_ref().unwrap();
                    assert!(!ledger.challenges["review"].used);
                    assert_eq!(ledger.headers[&crate::safety::hash(b"header")], expiry);
                } else {
                    result.unwrap();
                    assert!(c.ledger.lock().await.as_ref().unwrap().challenges["review"].used);
                }
            }
        }
    }

    #[tokio::test]
    async fn header_capacity_reached_during_telemetry_does_not_consume_challenge() {
        let c = std::sync::Arc::new(Confirmations::new(None));
        seeded(&c, entry()).await;
        let safety = Safety::new(std::sync::Arc::new(Telemetry(
            race_printer(),
            Some((c.clone(), u64::MAX - 2)),
        )));
        let error = c
            .consume(
                &safety,
                "review",
                &intent(),
                Some("header"),
                Duration::from_secs(10),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable));
        let guard = c.ledger.lock().await;
        let ledger = guard.as_ref().unwrap();
        assert!(!ledger.challenges["review"].used);
        assert_eq!(ledger.headers.len(), 10000);
        assert!(!ledger.headers.contains_key(&crate::safety::hash(b"header")));
    }

    #[tokio::test]
    async fn consume_rechecks_single_use_after_telemetry() {
        let c = std::sync::Arc::new(Confirmations::new(None));
        seeded(&c, entry()).await;
        let safety = Safety::new(std::sync::Arc::new(Telemetry(
            race_printer(),
            Some((c.clone(), u64::MAX)),
        )));
        assert_eq!(
            c.consume(
                &safety,
                "review",
                &intent(),
                Some("header"),
                Duration::from_secs(10)
            )
            .await
            .unwrap_err()
            .to_string(),
            refused().to_string()
        );
        assert!(c.ledger.lock().await.as_ref().unwrap().headers.is_empty());
    }

    #[tokio::test]
    async fn issue_start_summary_and_missing_review_are_action_specific() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part");
        std::fs::write(&file, b"synthetic").unwrap();
        let state = dir.path().join("state");
        std::fs::write(
            &state,
            serde_json::to_vec(&serde_json::json!({
                "reviews": {"job": {"printer": "p", "path": file,
                    "hash": crate::safety::hash(b"synthetic")}}
            }))
            .unwrap(),
        )
        .unwrap();
        let safety = Safety::new(std::sync::Arc::new(Telemetry(
            crate::backend::coverage_tests::printer(),
            None,
        )));
        safety.restore(&state).await.unwrap();
        safety.clear("p").await.unwrap();
        let c = Confirmations::new(None);
        let challenge = c
            .issue(
                &safety,
                Intent {
                    action: "start".into(),
                    job: Some("job".into()),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        assert!(challenge
            .summary
            .starts_with("Start printing 'Part' on Printer"));
        let c = Confirmations::new(None);
        assert_eq!(
            c.issue(
                &safety,
                Intent {
                    action: "start".into(),
                    job: Some("unreviewed".into()),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60)
            )
            .await
            .unwrap_err()
            .to_string(),
            "This job has no saved review. Prepare and review the job again."
        );
        assert!(c.ledger.lock().await.is_none());
        // A non-start action can have no digest, even on a printer reporting an HMS alert.
        let mut printer = crate::backend::coverage_tests::printer();
        printer.detail = Some("HMS synthetic alert".into());
        let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
        c.issue(&safety, intent(), Duration::ZERO, Duration::from_secs(60))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn resume_rejects_unrecognized_paused_detail() {
        let c = Confirmations::new(None);
        let mut printer = crate::backend::coverage_tests::printer();
        printer.state = PrinterState::Paused;
        printer.detail = Some("ATTENTION; synthetic fault".into());
        let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
        assert_eq!(
            c.issue(
                &safety,
                Intent {
                    action: "resume".into(),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60)
            )
            .await
            .unwrap_err()
            .to_string(),
            "This action is not possible now. Read fresh status and check bed clearance."
        );
        assert!(c.ledger.lock().await.is_none());
    }

    async fn unavailable_confirmation_is_unsent(action: &str) {
        for reason in ["expired", "used", "restarted"] {
            let c = Confirmations::new(None);
            let mut e = entry();
            e.challenge.intent.action = action.into();
            if matches!(action, "start" | "cancel") {
                e.challenge.intent.job = Some("b".repeat(32));
            }
            e.used = reason == "used";
            e.restarted = reason == "restarted";
            if reason == "expired" {
                e.challenge.expires_at = 10;
            }
            let intent = e.challenge.intent.clone();
            seeded(&c, e).await;
            let before = snapshot(&c).await;
            let error = c
                .consume(&safety(), "review", &intent, None, Duration::from_secs(10))
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::NotSent(_)),
                "{action}: {reason}: {error}"
            );
            let expected = if reason == "restarted" {
                "The service restarted. Ask for a new confirmation."
            } else {
                "This confirmation is no longer available. Ask for a new confirmation."
            };
            assert_eq!(error.to_string(), expected);
            // Exercise API normalization and both CLI error document builders.
            for bytes in crate::server::fuzz_error_reply(3, error.to_string())
                .await
                .unwrap()
            {
                let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    document,
                    serde_json::json!({"error": expected, "sent": false})
                );
            }
            let cli = crate::error_reply::CliError::from(error);
            assert_eq!(
                cli.document(),
                serde_json::json!({"error": expected, "sent": false})
            );
            assert_eq!(snapshot(&c).await, before);
        }
    }

    #[tokio::test]
    async fn expired_used_and_restarted_stop_are_unsent() {
        unavailable_confirmation_is_unsent("stop").await;
    }
    #[tokio::test]
    async fn expired_used_and_restarted_cancel_are_unsent() {
        unavailable_confirmation_is_unsent("cancel").await;
    }
    #[tokio::test]
    async fn expired_used_and_restarted_pause_are_unsent() {
        unavailable_confirmation_is_unsent("pause").await;
    }
    #[tokio::test]
    async fn expired_used_and_restarted_resume_are_unsent() {
        unavailable_confirmation_is_unsent("resume").await;
    }
    #[tokio::test]
    async fn expired_used_and_restarted_start_are_unsent() {
        unavailable_confirmation_is_unsent("start").await;
    }

    #[tokio::test]
    async fn expired_used_and_restarted_dispatch_confirmations_are_unsent() {
        // Dispatch uses a Start intent bound to the prepared job.
        unavailable_confirmation_is_unsent("start").await;
    }

    #[tokio::test]
    async fn used_confirmation_refuses_before_reading_telemetry() {
        let c = std::sync::Arc::new(Confirmations::new(None));
        let mut e = entry();
        e.used = true;
        seeded(&c, e).await;
        let before = snapshot(&c).await;
        let safety = Safety::new(std::sync::Arc::new(Telemetry(
            crate::backend::coverage_tests::printer(),
            Some((c.clone(), 99)),
        )));
        assert_eq!(
            c.consume(&safety, "review", &intent(), None, Duration::from_secs(10))
                .await
                .unwrap_err()
                .to_string(),
            refused().to_string()
        );
        assert_eq!(snapshot(&c).await, before);
    }

    #[tokio::test]
    async fn issue_resume_requires_paused_state_even_without_a_job() {
        let c = Confirmations::new(None);
        assert_eq!(
            c.issue(
                &safety(),
                Intent {
                    action: "resume".into(),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60)
            )
            .await
            .unwrap_err()
            .to_string(),
            "This action is not possible now. Read fresh status and check bed clearance."
        );
        assert!(c.ledger.lock().await.is_none());
        let mut printer = crate::backend::coverage_tests::printer();
        printer.detail = Some("HMS synthetic alert".into());
        let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
        assert_eq!(
            c.issue(
                &safety,
                Intent {
                    action: "start".into(),
                    job: Some("done".into()),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60)
            )
            .await
            .unwrap_err()
            .to_string(),
            "Resolve Bambu alerts before starting: HMS synthetic alert."
        );
        assert!(c.ledger.lock().await.is_none());
    }
    #[tokio::test]
    async fn clear_summary_asks_about_the_bed_without_stating_its_saved_state() {
        for clear in [Some(false), Some(true), None] {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.needs_clearing = clear;
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
            let c = Confirmations::new(None);
            let challenge = c
                .issue(&safety, intent(), Duration::ZERO, Duration::from_secs(60))
                .await
                .unwrap();
            // The saved bed state must not answer the question for the person.
            assert_eq!(
                challenge.summary,
                "Have you checked that the bed on Printer is clear? (idle)"
            );
        }
    }

    /// One job of a printer, in this state; the last says whether a start of it was ever tried.
    struct OneJob(Telemetry, JobState, bool);
    impl Backend for OneJob {
        fn printers(&self) -> crate::backend::Reply<'_, Vec<Printer>> {
            self.0.printers()
        }
        fn prepare<'a>(
            &'a self,
            id: &'a str,
            path: &'a std::path::Path,
            printer: &'a str,
            options: crate::backend::Options,
        ) -> crate::backend::Reply<'a, crate::backend::Estimate> {
            self.0.prepare(id, path, printer, options)
        }
        fn start<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            self.0.start(id)
        }
        fn cancel<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            self.0.cancel(id)
        }
        fn pause<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            self.0.pause(id)
        }
        fn resume<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            self.0.resume(id)
        }
        fn forget<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, ()> {
            self.0.forget(id)
        }
        fn job<'a>(&'a self, id: &'a str) -> crate::backend::Reply<'a, crate::backend::Job> {
            Box::pin(async move {
                Ok(crate::backend::Job {
                    detail: None,
                    id: id.into(),
                    printer: "p".into(),
                    name: "hook.3mf".into(),
                    state: self.1,
                    estimate: Default::default(),
                    progress: None,
                    seconds_left: None,
                })
            })
        }
        fn waiting_jobs<'a>(
            &'a self,
            ids: &'a [&'a str],
        ) -> crate::backend::Reply<'a, HashMap<String, crate::backend::Job>> {
            Box::pin(async move {
                let mut waiting = HashMap::new();
                for id in ids.iter().filter(|_| !self.2) {
                    waiting.insert((*id).to_owned(), self.job(id).await?);
                }
                Ok(waiting)
            })
        }
    }

    #[tokio::test]
    async fn only_a_job_that_was_never_started_is_called_a_file_to_discard() {
        let discard = "Discard the file 'hook.3mf', prepared for Printer? It has not been started.";
        for (state, tried, expected) in [
            (JobState::Ready, false, discard),
            // The reply to its start was lost, so it may be printing.
            (
                JobState::Ready,
                true,
                "Cancel printing 'hook.3mf' on Printer (",
            ),
            (
                JobState::Printing,
                true,
                "Cancel printing 'hook.3mf' on Printer (",
            ),
        ] {
            let printer = crate::backend::coverage_tests::printer();
            let backend = OneJob(Telemetry(printer, None), state, tried);
            let challenge = Confirmations::new(None)
                .issue(
                    &Safety::new(std::sync::Arc::new(backend)),
                    Intent {
                        action: "cancel".into(),
                        job: Some("one".into()),
                        ..intent()
                    },
                    Duration::ZERO,
                    Duration::from_secs(60),
                )
                .await
                .unwrap();
            let asked = &challenge.summary;
            assert!(asked.starts_with(expected), "{state:?}, {tried}: {asked}");
        }
    }

    #[tokio::test]
    async fn issue_summary_keeps_start_and_stop_wording() {
        let mut printer = crate::backend::coverage_tests::printer();
        printer.needs_clearing = Some(false);
        printer.controls.push("stop".into());
        printer.state = PrinterState::Printing;
        printer.job_id = Some("j1".into());
        printer.job_name = Some("bracket".into());
        let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
        let c = Confirmations::new(None);
        let stop = c
            .issue(
                &safety,
                Intent {
                    action: "stop".into(),
                    ..intent()
                },
                Duration::ZERO,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        assert_eq!(
            stop.summary,
            "Stop printing 'bracket' on Printer (printing)?"
        );
        let idle = Safety::new(std::sync::Arc::new(Telemetry(
            crate::backend::coverage_tests::printer(),
            None,
        )));
        let clear = c
            .issue(&idle, intent(), Duration::ZERO, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(
            clear.summary,
            "Have you checked that the bed on Printer is clear? (idle)"
        );
    }

    #[tokio::test]
    async fn consume_refuses_expiry_during_telemetry_without_consuming() {
        let c = std::sync::Arc::new(Confirmations::new(None));
        seeded(&c, entry()).await;
        let safety = Safety::new(std::sync::Arc::new(Telemetry(
            race_printer(),
            Some((c.clone(), u64::MAX - 1)),
        )));
        assert_eq!(
            c.consume(
                &safety,
                "review",
                &intent(),
                Some("header"),
                Duration::from_secs(99)
            )
            .await
            .unwrap_err()
            .to_string(),
            refused().to_string()
        );
        let guard = c.ledger.lock().await;
        assert!(!guard.as_ref().unwrap().challenges["review"].used);
        assert!(guard.as_ref().unwrap().headers.is_empty());
    }
    fn race_printer() -> Printer {
        let mut printer = crate::backend::coverage_tests::printer();
        printer.needs_clearing = Some(true);
        printer
    }
}

#[cfg(test)]
mod damage_regressions {
    use super::*;
    #[test]
    fn damaged_confirmation_state_fails_closed() {
        for bytes in [b"{".to_vec(), b"false".to_vec(), Vec::new()] {
            assert!(serde_json::from_slice::<Ledger>(&bytes).is_err());
        }
        for wrong_type in [false, true] {
            let mut value = serde_json::to_value(Ledger::default()).unwrap();
            assert!(serde_json::from_value::<Ledger>(value.clone()).is_ok());
            if wrong_type {
                value["headers"] = serde_json::json!(false);
            } else {
                value["future"] = serde_json::json!(true);
            }
            // A field from a newer version is ignored.
            let bytes = serde_json::to_vec(&value).unwrap();
            assert_eq!(
                serde_json::from_slice::<Ledger>(&bytes).is_err(),
                wrong_type
            );
        }
    }
}

#[cfg(test)]
mod damaged_ledger_disk_tests {
    use super::*;
    #[tokio::test]
    async fn damaged_ledger_is_not_reset_or_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("confirmations.json");
        for bytes in [
            b"".as_slice(),
            b"{",
            b"{\"challenges\":false,\"headers\":{}}",
        ] {
            std::fs::write(&path, bytes).unwrap();
            let c = Confirmations::new(Some(path.clone()));
            let mut ledger = None;
            assert_eq!(
                c.load(&mut ledger).await.unwrap_err().to_string(),
                storage_error().to_string()
            );
            assert!(ledger.is_none());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert!(c.load(&mut ledger).await.is_err());
        }
    }
}

#[cfg(test)]
#[path = "confirmation_races.rs"]
mod race_tests;

#[cfg(all(test, unix))]
mod stalled_read_tests {
    use super::coverage_tests::Telemetry;
    use super::*;

    #[tokio::test]
    async fn stalled_ledger_read_releases_stop_confirmation_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("confirmations.json");
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        // Keep a writer open without sending bytes. Dropping it also releases the
        // blocking filesystem read if the test fails, so runtime shutdown can finish.
        let writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let confirmations = std::sync::Arc::new(Confirmations::new(Some(path)));
        let reader = confirmations.clone();
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let mut task = tokio::spawn(async move {
            let mut ledger = reader.ledger.lock().await;
            entered.send(()).unwrap();
            reader.load(&mut ledger).await
        });
        waiting.await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(15), &mut task).await;
        if result.is_err() {
            task.abort();
        }
        // Close the synthetic FIFO even on the pre-fix failure path.
        drop(writer);
        assert_eq!(result.unwrap().unwrap().unwrap_err().to_string(),
            "Cannot read confirmations.json. Check the private data folder and restore a valid backup.");
        // Both issue() and consume() take this mutex before loading the ledger.
        let ledger = confirmations.ledger.try_lock().unwrap();
        assert!(ledger.is_none());
    }
    #[tokio::test]
    async fn memory_stop_and_cancel_capacity_is_bounded_and_expiry_reclaims_space() {
        for action in ["stop", "cancel"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("confirmations.json");
            std::fs::write(&path, b"damaged").unwrap();
            let c = Confirmations::new(Some(path.clone()));
            let mut printer = crate::backend::coverage_tests::printer();
            printer.state = PrinterState::Printing;
            printer.job_id = Some("live".into());
            printer.job_name = Some("Part".into());
            let safety = Safety::new(std::sync::Arc::new(Telemetry(printer, None)));
            let input = Intent {
                action: action.into(),
                printer: "p".into(),
                job: (action == "cancel").then(|| "one".into()),
            };
            for n in 0..10000 {
                let challenge = c
                    .issue(
                        &safety,
                        input.clone(),
                        Duration::ZERO,
                        Duration::from_secs(60),
                    )
                    .await
                    .unwrap();
                if n == 0 {
                    for field in 0..3 {
                        let mut wrong = input.clone();
                        match field {
                            0 => {
                                wrong.action =
                                    if action == "stop" { "cancel" } else { "stop" }.into()
                            }
                            1 => wrong.printer = "other".into(),
                            _ => wrong.job = Some("other".into()),
                        }
                        assert_eq!(
                            c.consume(&safety, &challenge.id, &wrong, None, Duration::ZERO)
                                .await
                                .unwrap_err()
                                .to_string(),
                            refused().to_string()
                        );
                    }
                    // Binding failures leave the original confirmation usable.
                    c.consume(&safety, &challenge.id, &input, None, Duration::ZERO)
                        .await
                        .unwrap();
                }
            }
            assert!(c.ledger.lock().await.is_none());
            for _ in 0..3 {
                assert!(matches!(
                    c.issue(
                        &safety,
                        input.clone(),
                        Duration::ZERO,
                        Duration::from_secs(60)
                    )
                    .await,
                    Err(Error::Unavailable)
                ));
                let guard = c.unsaved.lock().await;
                let ledger = guard.as_ref().unwrap();
                assert_eq!(ledger.challenges.len(), 10000);
                assert!(ledger.headers.is_empty());
            }
            // The issue path prunes expired replay headers as well as challenges.
            c.unsaved
                .lock()
                .await
                .as_mut()
                .unwrap()
                .headers
                .insert("expired".into(), 60);
            c.issue(
                &safety,
                input,
                Duration::from_secs(60),
                Duration::from_secs(60),
            )
            .await
            .unwrap();
            let guard = c.unsaved.lock().await;
            let ledger = guard.as_ref().unwrap();
            assert_eq!(ledger.challenges.len(), 1);
            assert!(ledger.headers.is_empty());
            assert_eq!(std::fs::read(&path).unwrap(), b"damaged");
        }
    }
}
