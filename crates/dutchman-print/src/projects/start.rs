//! A project review is copied with the job, without taking the project editor lock at Start.
use crate::backend::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

pub(crate) const CHANGED: &str = "The project part changed since review. Read project show, approve its current hash, and prepare a new job.";
#[derive(Deserialize, Serialize)]
pub(crate) struct Review {
    pub data: PathBuf,
    pub original: String,
    pub folder: PathBuf,
    pub file: PathBuf,
    pub hash: String,
}
pub(crate) async fn check(value: &Value, job: &str) -> Result<(), Error> {
    if value.is_null() {
        return Ok(());
    }
    let review: Review =
        serde_json::from_value(value.clone()).map_err(|_| Error::NotSent(CHANGED.into()))?;
    if !super::store::valid_hash(&review.hash) {
        return Err(Error::NotSent(CHANGED.into()));
    }
    if super::store::bound(&review.data, &review.original)
        .await
        .ok()
        .as_deref()
        != Some(job)
    {
        return Err(Error::NotSent(CHANGED.into()));
    }
    let valid = super::store::work(move || {
        let bytes =
            super::manifest::read_inside(&review.folder, &review.file, super::manifest::MAX_FILE)?;
        Ok(crate::safety::hash(&bytes) == review.hash)
    })
    .await
    .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(Error::NotSent(CHANGED.into()))
    }
}
