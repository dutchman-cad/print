use super::{manifest, Spec};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::sync::{Mutex, Semaphore};

// These locks are never acquired by Stop or Cancel, or by service initialization.
pub(crate) static EDIT: Mutex<()> = Mutex::const_new(());
static FILES: Semaphore = Semaphore::const_new(1);
pub(crate) const ERROR: &str = "Cannot read or save this project. Check the projects folder and restore a valid backup; printer controls are unaffected.";
pub(crate) const MAX_RUNS: usize = 5000;
/// Projects in use. Removed ones keep their records and do not count.
pub(crate) const MAX_PROJECTS: usize = 100;
/// All saved records, removed projects included.
pub(crate) const MAX_RECORDS: usize = 1000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Project {
    pub version: u32,
    pub id: String,
    pub spec: Spec,
    pub hashes: Vec<String>,
    pub runs: Vec<Run>,
    pub corrections: Vec<i64>,
    #[serde(default)]
    pub removed: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Run {
    pub part: usize,
    pub job: String,
    pub hash: String,
    // A durable terminal outcome is counted from this record, never incremented on a poll.
    pub outcome: Option<String>,
}
pub(crate) async fn work<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let permit = FILES.acquire().await.map_err(|_| ERROR)?;
        // Keep the permit with a stuck filesystem operation, even if its caller times out.
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            f()
        })
        .await
        .map_err(|_| ERROR.to_owned())?
    })
    .await
    .map_err(|_| "Reading project files took too long. Check the disk and try again.".to_owned())?
}
fn path(data: &Path, id: &str) -> Result<PathBuf, String> {
    crate::validate_job_id(id).map_err(str::to_owned)?;
    Ok(data.join("projects").join(format!("{id}.json")))
}
pub(crate) async fn folders(data: &Path) -> Result<(), String> {
    let path = data.join("projects").join("links");
    work(move || {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|_| ERROR)?;
        Ok(())
    })
    .await
}
pub(crate) async fn load(data: &Path, id: &str) -> Result<Project, String> {
    let path = path(data, id)?;
    let bytes = work(move || manifest::read(&path, 4 << 20))
        .await
        .map_err(|_| ERROR)?;
    let project: Project = serde_json::from_slice(&bytes).map_err(|_| ERROR)?;
    validate(&project)?;
    if project.id != id {
        return Err(ERROR.into());
    }
    Ok(project)
}
fn validate(p: &Project) -> Result<(), String> {
    let n = p.spec.parts.len();
    if p.version != 1
        || n == 0
        || n > 500
        || p.hashes.len() != n
        || p.corrections.len() != n
        || p.runs.len() > MAX_RUNS
        || p.spec.name.is_empty()
        || p.spec.name.len() > 256
        || p.spec.name.chars().any(char::is_control)
    {
        return Err(ERROR.into());
    }
    crate::validate_job_id(&p.id).map_err(|_| ERROR)?;
    for part in &p.spec.parts {
        if !(1..=10000).contains(&part.count)
            || !part.file.is_absolute()
            || part.file.as_os_str().len() > 4096
            || part.material.len() > 256
            || part.printer.len() > 256
            || part.note.len() > 256
            || part.options.validate().is_err()
            || part.options.plate == Some(0)
            || part
                .options
                .name
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 256 || s.chars().any(char::is_control))
            || part.material.is_empty()
            || part.printer.is_empty()
            || [&part.material, &part.printer, &part.note]
                .iter()
                .any(|s| s.chars().any(char::is_control))
        {
            return Err(ERROR.into());
        }
    }
    let mut jobs = std::collections::HashSet::new();
    for run in &p.runs {
        crate::validate_job_id(&run.job).map_err(|_| ERROR)?;
        if run.part == 0
            || run.part > n
            || !valid_hash(&run.hash)
            || !jobs.insert(&run.job)
            || run.outcome.as_deref().is_some_and(|s| {
                !matches!(
                    s,
                    "done"
                        | "failed"
                        | "cancelled"
                        | "stopped"
                        | "ended"
                        | "unresolved_after_restart"
                )
            })
        {
            return Err(ERROR.into());
        }
    }
    if !p.hashes.iter().all(|s| valid_hash(s))
        || p.corrections
            .iter()
            .any(|n| !(-5000..=10000000).contains(n))
    {
        return Err(ERROR.into());
    }
    Ok(())
}
pub(crate) fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(crate) async fn save(data: &Path, project: &Project) -> Result<(), String> {
    validate(project)?;
    let bytes = serde_json::to_vec(project).map_err(|_| ERROR)?;
    if bytes.len() > 4 << 20 {
        return Err(ERROR.into());
    }
    crate::safety::write_state(&path(data, &project.id)?, &bytes)
        .await
        .map_err(|_| ERROR.into())
}
pub(crate) async fn ids(data: &Path) -> Result<Vec<String>, String> {
    let dir = data.join("projects");
    work(move || {
        let entries = match std::fs::read_dir(dir) { Ok(entries) => entries, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()), Err(_) => return Err(ERROR.into()) };
        let mut ids = Vec::new();
        for (count, entry) in entries.enumerate() {
            if count >= MAX_RECORDS * 2 { return Err("Too many saved projects. Move old records out of the projects folder in the data folder.".into()); }
            let name = entry.map_err(|_| ERROR)?.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")).filter(|id| crate::validate_job_id(id).is_ok()) { ids.push(id.into()); }
        }
        if ids.len() > MAX_RECORDS { return Err("Too many saved projects. Move old records out of the projects folder in the data folder.".into()); }
        ids.sort();
        Ok(ids)
    }).await
}
pub(crate) async fn snapshot(folder: PathBuf, spec: &Spec) -> Result<Vec<String>, String> {
    let parts = spec.parts.clone();
    work(move || {
        let mut cache = std::collections::HashMap::new();
        let mut total = 0u64;
        let mut hashes = Vec::new();
        for part in parts {
            let hash = match cache.entry(part.file) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let bytes = manifest::read_inside(&folder, entry.key(), manifest::MAX_FILE)?;
                    total = total.saturating_add(bytes.len() as u64);
                    if total > 2 << 30 {
                        return Err(
                            "Project files exceed 2 GiB. Split this project into smaller projects."
                                .into(),
                        );
                    }
                    entry.insert(manifest::hash(&bytes))
                }
            };
            hashes.push(hash.clone());
        }
        Ok(hashes)
    })
    .await
}
fn link(data: &Path, job: &str) -> Result<PathBuf, String> {
    crate::validate_job_id(job).map_err(str::to_owned)?;
    Ok(data
        .join("projects")
        .join("links")
        .join(format!("{job}.json")))
}
pub(crate) async fn reserve(data: &Path, job: &str) -> Result<(), String> {
    crate::safety::write_state(
        &link(data, job)?,
        &serde_json::to_vec(job).map_err(|_| ERROR)?,
    )
    .await
    .map_err(|_| ERROR.into())
}
/// The ordinary queue records its final printer-specific job before offering Start.
/// Missing links mean ordinary work, so no project file or lock is consulted.
pub(crate) async fn bind(data: &Path, source: &str, bound: &str) -> Result<(), String> {
    // Nonservice jobs cannot have project links. Normal queue validation owns their IDs.
    if crate::validate_job_id(source).is_err() {
        return Ok(());
    }
    let path = link(data, source)?;
    match tokio::fs::symlink_metadata(&path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERROR.into()),
        Ok(_) => {
            crate::validate_job_id(bound).map_err(str::to_owned)?;
            crate::safety::write_state(&path, &serde_json::to_vec(bound).map_err(|_| ERROR)?)
                .await
                .map_err(|_| ERROR.into())
        }
    }
}
pub(crate) async fn bound(data: &Path, job: &str) -> Result<String, String> {
    let path = link(data, job)?;
    let bytes = work(move || manifest::read(&path, 1024))
        .await
        .map_err(|_| ERROR)?;
    let id: String = serde_json::from_slice(&bytes).map_err(|_| ERROR)?;
    crate::validate_job_id(&id).map_err(|_| ERROR)?;
    Ok(id)
}
