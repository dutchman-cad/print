//! In-memory diagnostics for state writes; never part of action authorization.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Default)]
pub struct SaveHealth(Mutex<Option<u64>>);
type Watchers = Vec<(PathBuf, Weak<SaveHealth>)>;
fn watchers() -> &'static Mutex<Watchers> {
    static WATCHERS: OnceLock<Mutex<Watchers>> = OnceLock::new();
    WATCHERS.get_or_init(Mutex::default)
}
impl SaveHealth {
    pub fn register(folder: &Path) -> Arc<Self> {
        let health = Arc::new(Self::default());
        let mut entries = watchers().lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|(_, health)| health.strong_count() > 0);
        if let Some(existing) = entries
            .iter()
            .find_map(|(path, watcher)| (path == folder).then(|| watcher.upgrade()).flatten())
        {
            return existing;
        }
        entries.push((folder.to_owned(), Arc::downgrade(&health)));
        health
    }
    pub(crate) fn failed_at(&self) -> Option<u64> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// Cancellation (including an enclosing Stop timeout) is a failed save too.
pub(crate) struct WriteObservation {
    health: Vec<Arc<SaveHealth>>,
    pub(crate) succeeded: bool,
}
impl WriteObservation {
    pub(crate) fn new(path: &Path) -> Self {
        let entries = watchers().lock().unwrap_or_else(|e| e.into_inner());
        Self {
            health: entries
                .iter()
                .filter(|(folder, _)| Some(folder.as_path()) == path.parent())
                .filter_map(|(_, health)| health.upgrade())
                .collect(),
            succeeded: false,
        }
    }
}
impl Drop for WriteObservation {
    fn drop(&mut self) {
        let failed_at = if self.succeeded {
            None
        } else {
            Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
        };
        for health in &self.health {
            *health.0.lock().unwrap_or_else(|e| e.into_inner()) = failed_at;
        }
    }
}

impl SaveHealth {
    pub fn annotate(&self, report: &mut serde_json::Value) {
        if let (Some(at), Some(object)) = (self.failed_at(), report.as_object_mut()) {
            object.insert("last_save_failed_at".into(), at.into());
        }
    }
}

/// Format a diagnostic without allowing an invalid timestamp to hide the report.
pub fn message(report: &serde_json::Value) -> Option<String> {
    let at = report.get("last_save_failed_at")?.as_u64()?;
    let date = i64::try_from(at)
        .ok()
        .and_then(|at| time::OffsetDateTime::from_unix_timestamp(at).ok());
    let local = date
        .and_then(|date| {
            let offset = time::UtcOffset::local_offset_at(date).unwrap_or(time::UtcOffset::UTC);
            date.to_offset(offset)
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(|| format!("Unix second {at}"));
    Some(format!("The service could not save its state at {local}. Check the private data folder's free space and write access."))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_reports_keep_the_timestamp_and_show_one_plain_line() {
        let report = serde_json::json!({"last_save_failed_at": 1700000000, "future": true});
        let line = message(&report).unwrap();
        assert!(line.starts_with("The service could not save its state at "));
        assert!(line.ends_with(". Check the private data folder's free space and write access."));
        assert!(!line.contains('\n'));
        assert!(message(&serde_json::json!({})).is_none());
        assert!(message(&serde_json::json!({"last_save_failed_at": u64::MAX})).is_some());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn readonly_folder_records_a_failed_save() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let health = SaveHealth::register(dir.path());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = crate::safety::write_state(&dir.path().join("state.json"), b"{}").await;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        // Privileged runners can write despite mode bits.
        if result.is_ok() {
            return;
        }
        let mut report = serde_json::json!({});
        health.annotate(&mut report);
        assert!(report["last_save_failed_at"].is_u64());
        assert!(message(&report).is_some());
    }
}
