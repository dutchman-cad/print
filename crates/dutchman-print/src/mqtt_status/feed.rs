//! Service adapter. Holds no action lock and never waits for the broker.
use super::{App, Shared};
use crate::backend::Backend as _;
use crate::mqtt_status::{Config, Snapshot};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

// Metadata probes do not open or parse the journal. Content reads happen once per
// observed file change, including replacement or removal by another CLI process.
#[derive(PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
#[derive(Default)]
struct Latest {
    stamp: Option<Option<Stamp>>,
    value: serde_json::Value,
}
impl Latest {
    async fn get(&mut self, root: &Path) -> serde_json::Value {
        let stamp = match tokio::fs::metadata(root.join("history.jsonl")).await {
            Ok(meta) if !meta.is_file() => return serde_json::Value::Null,
            Ok(meta) => match meta.modified() {
                Ok(modified) => Some(Stamp {
                    len: meta.len(),
                    modified,
                    created: meta.created().ok(),
                }),
                Err(_) => return self.value.clone(),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return self.value.clone(),
        };
        if self.stamp.as_ref() != Some(&stamp) {
            self.value = crate::history::mqtt_latest(root)
                .await
                .and_then(|r| serde_json::to_value(r).ok())
                .unwrap_or_default();
            self.stamp = Some(stamp);
        }
        self.value.clone()
    }
}

/// Well below the 60 seconds after which a printer counts as unavailable: a reading is at most
/// two of these old, so a printer that answers stays available also when nobody else reads it.
const REFRESH: Duration = Duration::from_secs(15);

async fn refresh(backend: std::sync::Weak<crate::safety::Safety>) {
    loop {
        let Some(backend) = backend.upgrade() else {
            return;
        };
        if backend.telemetry.needs_refresh(REFRESH) {
            let _ = tokio::time::timeout(Duration::from_secs(5), backend.printers()).await;
        }
        drop(backend);
        tokio::time::sleep(REFRESH).await;
    }
}

pub(super) fn start(config: Config, app: &Shared) {
    let tx = crate::mqtt_status::start_saved(
        config,
        Some(app.config.storage.data_dir.join("mqtt-discovery.json")),
    );
    let weak = Arc::downgrade(app);
    let backend = Arc::downgrade(&app.backend);
    // One bootstrap read, then a refresh only when a reading gets old. Regular service
    // readers keep the cache fresh without any additional printer requests.
    tokio::spawn(refresh(backend));
    tokio::spawn(async move {
        let mut latest = Latest::default();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Some(app): Option<Arc<App>> = weak.upgrade() else {
                return;
            };
            let printers = app.backend.telemetry.snapshot();
            let queue_length = match app.queue.try_lock() {
                Ok(queue) => queue.len(),
                Err(_) => tx.borrow().queue_length,
            };
            let root = app.config.storage.data_dir.clone();
            drop(app);
            // Neither a slow journal nor MQTT owns the service or delays its shutdown.
            let last_ended =
                match tokio::time::timeout(Duration::from_secs(3), latest.get(&root)).await {
                    Ok(value) => value,
                    Err(_) => latest.value.clone(),
                };
            tx.send_replace(Snapshot {
                printers,
                queue_length,
                last_ended,
            });
        }
    });
}

#[cfg(test)]
#[path = "feed_tests.rs"]
mod tests;
