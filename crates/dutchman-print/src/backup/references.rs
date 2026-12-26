//! Cross-file checks: a stable but incomplete copy must not be called a usable backup.
use super::*;
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub(super) struct References {
    jobs: HashSet<String>,
    queued: Vec<String>,
    folders: BTreeMap<String, String>,
    paths: Vec<String>,
}
#[derive(Deserialize)]
struct JobPath {
    path: Option<String>,
}
#[derive(Deserialize)]
struct QueueRef {
    job: String,
    prepared: Option<String>,
}
#[derive(Deserialize)]
struct SavedRef {
    files: Option<String>,
}
#[derive(Deserialize)]
struct SafetyRef {
    reviews: BTreeMap<String, JobPath>,
}
impl References {
    pub(super) fn read(&mut self, entry: &Entry, bytes: &[u8]) -> Result<()> {
        match entry.name.as_str() {
            "jobs.json" => {
                container::json_limits(bytes)?;
                let jobs: BTreeMap<String, JobPath> =
                    serde_json::from_slice(bytes).map_err(|_| INVALID)?;
                for (id, job) in jobs {
                    self.jobs.insert(id);
                    self.paths.extend(job.path);
                }
            }
            "queue.json" => {
                container::json_limits(bytes)?;
                let entries: Vec<QueueRef> = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
                for entry in entries {
                    self.queued.push(entry.job);
                    self.queued.extend(entry.prepared);
                }
            }
            "saved.json" => {
                container::json_limits(bytes)?;
                let entries: BTreeMap<String, SavedRef> =
                    serde_json::from_slice(bytes).map_err(|_| INVALID)?;
                for (id, entry) in entries {
                    self.folders.insert(id.clone(), entry.files.unwrap_or(id));
                }
            }
            "safety.json" => {
                container::json_limits(bytes)?;
                let safety: SafetyRef = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
                self.paths
                    .extend(safety.reviews.into_values().filter_map(|r| r.path));
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn finish(&self, index: &Index) -> Result<()> {
        let names: HashSet<_> = index.files.iter().map(|e| e.name.as_str()).collect();
        let source = index
            .source_data_dir
            .to_str()
            .ok_or(INVALID)?
            .replace('\\', "/");
        for path in &self.paths {
            let portable = path.replace('\\', "/");
            if let Some(relative) =
                portable.strip_prefix(&format!("{}/", source.trim_end_matches('/')))
            {
                container::name(relative)?;
                if !names.contains(relative) {
                    return Err(INCOMPLETE.into());
                }
            }
        }
        for job in &self.queued {
            if !self.jobs.contains(job) {
                return Err(INCOMPLETE.into());
            }
            let folder = self.folders.get(job).unwrap_or(job);
            crate::validate_job_id(folder).map_err(|_| INVALID)?;
            if !["input.3mf", "input.stl", "input.gcode", "input.bgcode"]
                .iter()
                .any(|name| names.contains(format!("{folder}/{name}").as_str()))
            {
                return Err(INCOMPLETE.into());
            }
        }
        Ok(())
    }
}
