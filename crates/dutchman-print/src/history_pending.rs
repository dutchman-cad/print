//! Pending audit metadata is isolated from machine safety state and its locks.
use crate::history::Record;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};
use tokio::sync::{mpsc, oneshot, watch, Mutex};

pub(crate) type Records = HashMap<String, Record>;
enum Write {
    Save,
    Flush(oneshot::Sender<()>),
}
#[derive(Default)]
pub(crate) struct Pending {
    pub records: Mutex<Records>,
    writer: OnceLock<mpsc::Sender<Write>>,
    latest: Arc<OnceLock<watch::Sender<Vec<u8>>>>,
    legacy: OnceLock<Records>,
    migrated: Arc<AtomicBool>,
    #[cfg(test)]
    pub hook: Arc<WriteHook>,
}
#[derive(Default, Deserialize)]
struct Legacy {
    #[serde(default)]
    history: Records,
}
impl Pending {
    /// Called while the records mutex is held: snapshots are enqueued in mutation
    /// order. The writer owns the bytes and never takes the records mutex.
    pub fn changed(&self, path: &Path, records: &Records) {
        let bytes = match serde_json::to_vec(records) {
            Ok(bytes) => bytes,
            Err(_) => {
                crate::history::log_error();
                return;
            }
        };
        let writer = self.writer.get_or_init(|| {
            let (sender, mut receiver) = mpsc::channel(64);
            let (latest, mut snapshots) = watch::channel(bytes.clone());
            let _ = self.latest.set(latest);
            let path = path.to_path_buf();
            let migrated = self.migrated.clone();
            #[cfg(test)]
            let hook = self.hook.clone();
            tokio::spawn(async move {
                while let Some(write) = receiver.recv().await {
                    match write {
                        Write::Save => {
                            #[cfg(test)]
                            hook.before_write().await;
                            let bytes = snapshots.borrow_and_update().clone();
                            if crate::safety::write_state(&path, &bytes).await.is_ok() {
                                migrated.store(true, Ordering::Release);
                            } else {
                                crate::history::log_error();
                            }
                        }
                        Write::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            });
            sender
        });
        if let Some(latest) = self.latest.get() {
            latest.send_replace(bytes);
        }
        // A full channel already contains a wakeup: that wakeup reads the newest
        // snapshot, rather than an obsolete copy captured when it was queued.
        if let Err(mpsc::error::TrySendError::Closed(_)) = writer.try_send(Write::Save) {
            crate::history::log_error();
        }
    }
    pub async fn flush(&self) {
        if let Some(writer) = self.writer.get() {
            let (sender, done) = oneshot::channel();
            if writer.send(Write::Flush(sender)).await.is_ok() {
                let _ = done.await;
            }
        }
    }
    pub async fn restore(&self, path: &Path, safety_bytes: Option<&[u8]>) {
        let records = match crate::safety::read_state(path).await {
            Ok(bytes) => match parse_pending(&bytes) {
                Ok(records) if records.len() <= 5000 => {
                    self.migrated.store(true, Ordering::Release);
                    Some(records)
                }
                _ => {
                    eprintln!("{READ_ERROR}");
                    // The next history write replaces this file, so keep what it held.
                    // Damaged history must never stop printer actions.
                    let copy = path.with_extension("damaged.json");
                    if crate::safety::write_state(&copy, &bytes).await.is_err() {
                        crate::history::log_error();
                    }
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => {
                eprintln!("{READ_ERROR}");
                None
            }
        };
        // Once a pending file exists it is authoritative, including an empty map.
        // Old safety snapshots must not resurrect already archived executions.
        if let Some(records) = records {
            *self.records.lock().await = records;
        } else if let Some(bytes) = safety_bytes {
            match parse_legacy(bytes) {
                Ok(legacy) if legacy.history.len() <= 5000 => {
                    if !legacy.history.is_empty() {
                        let _ = self.legacy.set(legacy.history.clone());
                        let mut records = self.records.lock().await;
                        *records = legacy.history;
                        self.changed(path, &records);
                    }
                }
                Err(message) => eprintln!("{message}"),
                Ok(_) => eprintln!("{READ_ERROR}"),
            }
        }
    }
    pub fn safety_bytes(&self, state: &impl Serialize) -> Result<Vec<u8>, serde_json::Error> {
        // Until the migration snapshot is durable, retain the immutable legacy
        // payload in safety checkpoints. This takes no history lock and prevents
        // a crash between safety checkpointing and the pending writer losing it.
        if !self.migrated.load(Ordering::Acquire) {
            if let Some(history) = self.legacy.get() {
                #[derive(Serialize)]
                struct Migrating<'a, T> {
                    #[serde(flatten)]
                    state: &'a T,
                    history: &'a Records,
                }
                return serde_json::to_vec(&Migrating { state, history });
            }
        }
        serde_json::to_vec(state)
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct WriteHook {
    pub block: AtomicBool,
    pub entered: tokio::sync::Notify,
    pub waiting: AtomicBool,
    pub release: tokio::sync::Notify,
}
#[cfg(test)]
impl WriteHook {
    pub(crate) async fn before_write(&self) {
        if self.block.swap(false, Ordering::AcqRel) {
            self.waiting.store(true, Ordering::Release);
            self.entered.notify_one();
            self.release.notified().await;
            self.waiting.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excessive_record_counts_have_specific_errors() {
        let record = serde_json::json!({
            "printer": "one", "printer_kind": "simulated",
            "outcome": "", "ended_at": ""
        });
        let records: serde_json::Map<String, serde_json::Value> = (0..5001)
            .map(|i| (format!("job{i}"), record.clone()))
            .collect();
        let bytes = serde_json::to_vec(&records).unwrap();
        assert_eq!(parse_pending(&bytes).err(), Some(READ_ERROR));
        let legacy = serde_json::to_vec(&serde_json::json!({"history": records})).unwrap();
        assert_eq!(
            parse_legacy(&legacy).err(),
            Some("Cannot read legacy history in safety.json. Check the private data folder.")
        );
    }

    #[tokio::test]
    async fn malformed_or_unreadable_pending_and_legacy_leave_records_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending");
        let pending = Pending::default();
        std::fs::write(&path, b"invalid json").unwrap();
        pending.restore(&path, Some(b"invalid legacy")).await;
        assert!(pending.records.lock().await.is_empty());
        assert!(!pending.migrated.load(Ordering::Acquire));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        pending.restore(&path, None).await;
        assert!(pending.records.lock().await.is_empty());
        assert!(!pending.migrated.load(Ordering::Acquire));
        pending.changed(&path.join("missing").join("state"), &Records::new());
        pending.flush().await;
        assert!(!pending.migrated.load(Ordering::Acquire));
        assert!(!path.join("missing").exists());
    }

    #[tokio::test]
    async fn saturated_writer_preserves_queued_snapshot_and_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending");
        let pending = Pending::default();
        pending.hook.block.store(true, Ordering::Release);
        pending.changed(&path, &Records::new());
        pending.hook.entered.notified().await;
        for _ in 0..65 {
            pending.changed(&path, &Records::new());
        }
        let record: Record = serde_json::from_value(serde_json::json!({
            "printer":"one", "printer_kind":"simulated", "outcome":"done", "ended_at":""
        }))
        .unwrap();
        let newest = Records::from([("latest".into(), record)]);
        pending.changed(&path, &newest);
        pending.hook.release.notify_one();
        pending.flush().await;
        assert!(parse_pending(&std::fs::read(&path).unwrap())
            .unwrap()
            .contains_key("latest"));
        assert!(pending.migrated.load(Ordering::Acquire));
    }
}

const READ_ERROR: &str =
    "Cannot read history-pending.json. Check the private data folder and restore a valid backup.";
fn parse_pending(bytes: &[u8]) -> Result<Records, &'static str> {
    if bytes.len() > 16 << 20 {
        return Err(READ_ERROR);
    }
    let records: Records = serde_json::from_slice(bytes).map_err(|_| READ_ERROR)?;
    if records.len() > 5000 {
        return Err(READ_ERROR);
    }
    Ok(records)
}
fn parse_legacy(bytes: &[u8]) -> Result<Legacy, &'static str> {
    if bytes.len() > 16 << 20 {
        return Err("Cannot read legacy history in safety.json. Check the private data folder.");
    }
    let legacy: Legacy = serde_json::from_slice(bytes)
        .map_err(|_| "Cannot read legacy history in safety.json. Check the private data folder.")?;
    if legacy.history.len() > 5000 {
        return Err("Cannot read legacy history in safety.json. Check the private data folder.");
    }
    Ok(legacy)
}
#[doc(hidden)]
pub fn fuzz_pending(bytes: &[u8]) {
    let _ = parse_pending(bytes);
    let _ = parse_legacy(bytes);
}

#[cfg(test)]
mod state_parser_tests {
    use super::*;
    #[test]
    fn malformed_state_messages() {
        for bytes in [
            b"{".as_slice(),
            b"false",
            b"{\"version\":999}",
            &vec![b' '; (16 << 20) + 1],
        ] {
            let result = parse_pending(bytes);
            assert_eq!(result.err().unwrap(), "Cannot read history-pending.json. Check the private data folder and restore a valid backup.");
        }
    }
}

#[cfg(test)]
mod legacy_parser_tests {
    use super::*;
    #[test]
    fn legacy_messages_and_unversioned_compatibility() {
        for bytes in [
            b"{".as_slice(),
            b"false",
            b"{\"history\":false}",
            &vec![b' '; (16 << 20) + 1],
        ] {
            assert_eq!(
                parse_legacy(bytes).err().unwrap(),
                "Cannot read legacy history in safety.json. Check the private data folder."
            );
        }
        // These formats have no version discriminator; unknown fields stay compatible.
        assert!(parse_legacy(b"{\"version\":999}")
            .unwrap()
            .history
            .is_empty());
    }
}

#[cfg(test)]
mod exact_limit_tests {
    use super::*;
    #[test]
    fn pending_and_legacy_count_limit_and_one_past() {
        let record: Record = serde_json::from_value(serde_json::json!({"printer":"p","printer_kind":"simulated","outcome":"done","ended_at":"2026-10-30T00:01:00Z"})).unwrap();
        let mut records = Records::new();
        for i in 0..5000 {
            records.insert(i.to_string(), record.clone());
        }
        assert_eq!(
            parse_pending(&serde_json::to_vec(&records).unwrap())
                .unwrap()
                .len(),
            5000
        );
        assert_eq!(
            parse_legacy(&serde_json::to_vec(&serde_json::json!({"history":records})).unwrap())
                .unwrap()
                .history
                .len(),
            5000
        );
        records.insert("extra".into(), record);
        assert_eq!(
            parse_pending(&serde_json::to_vec(&records).unwrap())
                .err()
                .unwrap(),
            READ_ERROR
        );
        assert_eq!(
            parse_legacy(&serde_json::to_vec(&serde_json::json!({"history":records})).unwrap())
                .err()
                .unwrap(),
            "Cannot read legacy history in safety.json. Check the private data folder."
        );
    }
    #[test]
    fn pending_byte_limit_and_one_past() {
        let mut bytes = b"{}".to_vec();
        bytes.resize(16 << 20, b' ');
        assert!(parse_pending(&bytes).unwrap().is_empty());
        bytes.push(b' ');
        assert_eq!(parse_pending(&bytes).err().unwrap(), READ_ERROR);
    }
    #[test]
    fn legacy_byte_limit_and_one_past() {
        let mut bytes = b"{}".to_vec();
        bytes.resize(16 << 20, b' ');
        assert!(parse_legacy(&bytes).unwrap().history.is_empty());
        bytes.push(b' ');
        assert_eq!(
            parse_legacy(&bytes).err().unwrap(),
            "Cannot read legacy history in safety.json. Check the private data folder."
        );
    }
}
