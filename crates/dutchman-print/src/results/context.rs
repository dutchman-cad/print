//! Preparation metadata kept separately from history and machine state.
use super::*;
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Context {
    pub job_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filament_preset: Option<String>,
}
impl Context {
    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.job_id.len() > 256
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
pub(crate) async fn save(root: &Path, context: Context) -> Result<(), Error> {
    context.validate()?;
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let _lock = store::lock(&root, "result-context.lock")?;
        // Metadata is bounded by bytes, independently of the answer journal.
        store::append_line(&root, "result-context.jsonl", &context)
    })
    .await
    .map_err(store::error)?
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
