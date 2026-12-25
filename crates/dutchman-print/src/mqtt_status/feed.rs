//! Service adapter. Holds no action lock and never waits for the broker.
use super::{App, Shared};
use crate::backend::Backend as _;
use crate::mqtt_status::{Config, Snapshot};
use std::{sync::Arc, time::Duration};
pub(super) fn start(config: Config, app: &Shared) {
    let tx = crate::mqtt_status::start_saved(
        config,
        Some(app.config.storage.data_dir.join("mqtt-discovery.json")),
    );
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let Some(app): Option<Arc<App>> = weak.upgrade() else {
                return;
            };
            let read = async {
                let printers = app.backend.printers().await.ok()?;
                let queue_length = app.queue.try_lock().ok()?.len();
                let last_ended = crate::history::mqtt_latest(&app.config.storage.data_dir)
                    .await
                    .and_then(|r| serde_json::to_value(r).ok())
                    .unwrap_or_default();
                Some(Snapshot {
                    printers,
                    queue_length,
                    last_ended,
                })
            };
            if let Ok(Some(snapshot)) = tokio::time::timeout(Duration::from_secs(5), read).await {
                tx.send_replace(snapshot);
            }
        }
    });
}
