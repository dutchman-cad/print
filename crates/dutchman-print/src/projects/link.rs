//! Which job a project's queued part ended up as. The queue may prepare a part again for
//! another printer, under a new ID. Stop and Cancel never read or write these files.
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

pub(crate) fn path(data: &Path, job: &str) -> Result<PathBuf> {
    crate::validate_job_id(job).map_err(|_| Error::from(ErrorKind::InvalidInput))?;
    Ok(data
        .join("projects")
        .join("links")
        .join(format!("{job}.json")))
}

/// Records the job that will be started for a queued one, before a Start is offered.
/// A job without a link belongs to no project, and nothing is written for it.
pub(crate) async fn bind(data: &Path, source: &str, bound: &str) -> Result<()> {
    // Job IDs that the service didn't make can't have a link. The queue checks them itself.
    let Ok(path) = path(data, source) else {
        return Ok(());
    };
    let limit = std::time::Duration::from_secs(5);
    match tokio::time::timeout(limit, tokio::fs::symlink_metadata(&path)).await {
        Ok(Err(e)) if e.kind() == ErrorKind::NotFound => Ok(()),
        Ok(Ok(_)) => crate::safety::write_state(&path, &serde_json::to_vec(bound)?).await,
        Ok(Err(e)) => Err(e),
        Err(_) => Err(ErrorKind::TimedOut.into()),
    }
}
