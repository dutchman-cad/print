//! Only an explicit opt-in can read an existing, locally prepared PNG for delivery.
use super::{io, Config};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};
#[derive(Deserialize)]
struct SavedJob {
    files: Option<String>,
}
pub(super) async fn load(config: &Config, root: &Path, job: Option<&str>) -> Option<Vec<u8>> {
    if !config.preview || !supports(&config.kind) {
        return None;
    }
    let id = job?;
    crate::validate_job_id(id).ok()?;
    let bytes = io::read(&root.join("saved.json"), 16 << 20, false)
        .await
        .ok()?;
    let saved: BTreeMap<String, SavedJob> =
        io::run(move || serde_json::from_slice(&bytes).map_err(std::io::Error::other))
            .await
            .ok()?;
    if saved.len() > 10000 {
        return None;
    }
    let entry = saved.get(id)?;
    let folder = entry.files.as_deref().unwrap_or(id);
    let path = crate::job_dir(root, folder).ok()?.join("preview.png");
    let bytes = io::read(&path, crate::thumbnail::MAX_BYTES, false)
        .await
        .ok()?;
    bytes.starts_with(crate::thumbnail::PNG).then_some(bytes)
}
pub(super) fn supports(kind: &str) -> bool {
    matches!(kind, "ntfy" | "discord" | "telegram" | "webhook")
}
