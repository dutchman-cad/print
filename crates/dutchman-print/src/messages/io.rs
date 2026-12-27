//! One bounded, detached worker for message files, trust loading and DNS. A stuck disk or
//! resolver can stop messages, but never uses the runtime pool shutdown waits for.
use std::time::Duration;
use std::{
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, OnceLock,
    },
};
type Job = Box<dyn FnOnce() + Send>;
static WORKER: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();
pub(super) async fn run<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let worker = WORKER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel::<Job>(8);
            std::thread::Builder::new()
                .name("print-messages".into())
                .spawn(move || {
                    while let Ok(job) = receiver.recv() {
                        job();
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
        .ok_or_else(|| io::Error::other("Message worker unavailable"))?;
    let (sender, result) = tokio::sync::oneshot::channel();
    worker
        .try_send(Box::new(move || {
            if !sender.is_closed() {
                let _ = sender.send(work());
            }
        }))
        .map_err(|_| io::Error::other("Message worker busy"))?;
    tokio::time::timeout(Duration::from_secs(3), result)
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
        .map_err(|_| io::Error::other("Message worker stopped"))?
}
pub(super) async fn read(path: &Path, cap: usize, private: bool) -> io::Result<Vec<u8>> {
    let path = path.to_owned();
    run(move || {
        let metadata = std::fs::symlink_metadata(&path)?;
        if !metadata.is_file() || metadata.len() > cap as u64 {
            return Err(io::Error::other("Message file invalid"));
        }
        let file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > cap as u64 {
            return Err(io::Error::other("Message file invalid"));
        }
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut bytes = Vec::new();
        file.take(cap as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > cap {
            return Err(io::Error::other("Message file too large"));
        }
        Ok(bytes)
    })
    .await
}
struct Claim(Arc<AtomicBool>);
impl Drop for Claim {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
pub(super) async fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > 1 << 20 {
        return Err(io::Error::other("Message state too large"));
    }
    let (path, bytes) = (path.to_owned(), bytes.to_vec());
    let canceled = Arc::new(AtomicBool::new(false));
    let claim = Claim(canceled.clone());
    let result = run(move || replace(&path, &bytes, &canceled)).await;
    drop(claim);
    result
}
fn replace(path: &Path, bytes: &[u8], canceled: &AtomicBool) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    if canceled.load(Ordering::SeqCst) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let temporary: PathBuf = path.with_extension(format!(
        "messages-{}-{}.new",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut created = false;
    let result = (|| {
        let mut file = options.open(&temporary)?;
        created = true;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if canceled.swap(true, Ordering::SeqCst) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        for attempt in 0..25 {
            match std::fs::rename(&temporary, path) {
                Err(e)
                    if cfg!(windows)
                        && attempt < 24
                        && matches!(
                            e.kind(),
                            io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock
                        ) =>
                {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Ok(()) => {
                    #[cfg(unix)]
                    if let Some(parent) = path.parent() {
                        std::fs::File::open(parent)?.sync_all()?;
                    }
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other("Message state replacement failed"))
    })();
    if created && result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
