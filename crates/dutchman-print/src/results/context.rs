//! Preparation metadata kept separately from history and machine state.
use super::*;
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Context {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_preset: Option<String>,
}
impl Context {
    pub(super) fn validate(&self) -> Result<(), Error> {
        if self
            .prepared_at
            .as_deref()
            .is_some_and(|t| crate::history::parse_time(t).is_err())
            || self.job_id.len() > 256
            || self.pieces.is_some_and(|n| n == 0 || n > MAX_COUNT)
            || self
                .filament_preset
                .as_ref()
                .is_some_and(|s| s.len() > 256 || s.chars().any(char::is_control))
        {
            return Err(store::error("invalid context"));
        }
        Ok(())
    }
}
pub(crate) async fn remember(root: &Path, context: Context) {
    if let Err(error) = save(root, context).await {
        log_line!("{error}");
    }
}
pub(super) const WARNING: &str = "Print preparation details could not be read. Piece counts and filament presets may be unknown. Check result-context.jsonl, permissions and available space in the private data folder.";
pub(crate) async fn save(root: &Path, mut context: Context) -> Result<(), Error> {
    context.prepared_at.get_or_insert_with(crate::history::now);
    context.validate()?;
    let work_root = root.to_owned();
    store::worker(root, move || append(&work_root, context)).await
}
fn append(root: &Path, context: Context) -> Result<(), Error> {
    let _lock = store::lock(root, "result-context.lock")?;
    // Allow bounded recovery of older journals already beyond the read limit.
    let journal = store::scan::<Context>(
        &root.join("result-context.jsonl"),
        store::MAX_BYTES,
        store::MAX_LINE,
        100_000,
    )?;
    if journal.damaged {
        return Err(store::error("damaged context"));
    }
    for old in &journal.records {
        old.validate()?;
    }
    let new_line = store::line(&context)?;
    store::recover_tail(root, "result-context.jsonl", &journal)?;
    if journal.records.len() < store::MAX_HISTORY
        && journal.valid_bytes.saturating_add(new_line.len() as u64) <= store::MAX_BYTES
    {
        return store::append_line(root, "result-context.jsonl", &context);
    }
    let history = store::history_snapshot(&root.join("history.jsonl"))?;
    let jobs: std::collections::BTreeSet<_> = history
        .records
        .iter()
        .filter_map(|r| r.job_id.as_deref())
        .collect();
    let cutoff = time::OffsetDateTime::now_utc() - time::Duration::days(90);
    let new_job = context.job_id.clone();
    let mut newest = BTreeMap::new();
    for old in journal.records.into_iter().chain(std::iter::once(context)) {
        newest.insert(old.job_id.clone(), old);
    }
    newest.retain(|job, c| {
        job == &new_job
            || jobs.contains(job.as_str())
            || c.prepared_at
                .as_deref()
                .and_then(|t| crate::history::parse_time(t).ok())
                .is_some_and(|t| t >= cutoff)
    });
    if newest.len() > store::MAX_HISTORY {
        return Err(Error::Failed("Print preparation details are full. Back up result-context.jsonl and reduce retained history before trying again. Results can still be saved with unknown details.".into()));
    }
    let mut text = String::new();
    for c in newest.values() {
        let line = store::line(c)?;
        if (text.len() as u64).saturating_add(line.len() as u64) > store::MAX_BYTES {
            return Err(store::error("context capacity"));
        }
        text.push_str(&line);
    }
    store::rewrite(root, "result-context.jsonl", &text)
}
pub(super) async fn load_all(root: &Path) -> Result<BTreeMap<String, Context>, Error> {
    store::contexts(root).await
}
pub(super) async fn read(root: &Path, job: &str) -> Result<Context, Error> {
    Ok(load_all(root).await?.remove(job).unwrap_or_default())
}

// Preparation alone may wait briefly for metadata. No machine action calls this path.
pub(crate) async fn prepared(
    root: &Path,
    id: &str,
    filament: Option<String>,
    sliced: bool,
    backend: &dyn crate::backend::Backend,
) {
    let work = async {
        let pieces = backend.result_pieces(id).await.ok().flatten();
        remember(
            root,
            Context {
                job_id: id.into(),
                prepared_at: None,
                pieces,
                filament_preset: if sliced { None } else { filament },
            },
        )
        .await;
    };
    if tokio::time::timeout(std::time::Duration::from_millis(500), work)
        .await
        .is_err()
    {
        log_line!("Print result metadata could not be saved in time. Piece counts or filament presets may be unknown; printer actions are unaffected.");
    }
}
