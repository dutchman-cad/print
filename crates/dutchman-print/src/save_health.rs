//! In-memory diagnostics for state writes; never part of action authorization.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Default)]
pub(crate) struct SaveHealth(Mutex<Option<u64>>);
type Watchers = Vec<(PathBuf, Weak<SaveHealth>)>;
fn watchers() -> &'static Mutex<Watchers> {
    static WATCHERS: OnceLock<Mutex<Watchers>> = OnceLock::new();
    WATCHERS.get_or_init(Mutex::default)
}
impl SaveHealth {
    pub(crate) fn register(folder: &Path) -> Arc<Self> {
        let health = Arc::new(Self::default());
        let mut entries = watchers().lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|(_, health)| health.strong_count() > 0);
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
