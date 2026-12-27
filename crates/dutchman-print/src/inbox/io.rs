//! Bounded filesystem work on dedicated threads, never Tokio's shutdown pool.
use super::{MAX_FILES, MAX_RECORDS};
use serde::{Deserialize, Serialize};
use std::fs::{File, Metadata};
#[cfg(unix)]
use std::path::Component;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime};

const UNAVAILABLE: &str =
    "Cannot read or write the watched folder. Restore it and check its permissions.";
pub(crate) const SLOW: &str =
    "The watched folder is taking too long. Check its disk or network connection.";
pub(crate) const CHANGED: &str = "The file changed while being read. Waiting for it to settle.";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    size: u64,
    modified: SystemTime,
    #[serde(default)]
    identity: Option<(u64, u64)>,
}
impl Stamp {
    fn of(meta: &Metadata) -> Result<Self, String> {
        if !meta.is_file() {
            return Err(UNAVAILABLE.into());
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().map_err(|_| UNAVAILABLE)?,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt as _;
                Some((meta.dev(), meta.ino()))
            },
            #[cfg(not(unix))]
            identity: None,
        })
    }
}
#[derive(Clone)]
pub(crate) struct Seen {
    pub name: String,
    pub stamp: Stamp,
}

/// At most one listing or metadata operation per folder, even after a timeout.
/// Content reads have their own bounded slots. A hung filesystem cannot
/// consume the shared blocking pool, create unbounded workers, or delay runtime shutdown.
pub(crate) struct Worker {
    send: std::sync::mpsc::SyncSender<Box<dyn FnOnce() + Send>>,
    busy: Arc<AtomicBool>,
}
impl Worker {
    pub fn new() -> Result<Self, String> {
        let (send, receive) = std::sync::mpsc::sync_channel::<Box<dyn FnOnce() + Send>>(1);
        std::thread::Builder::new()
            .name("print-inbox".into())
            .spawn(move || {
                while let Ok(work) = receive.recv() {
                    work();
                }
            })
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            send,
            busy: Arc::default(),
        })
    }
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(
                "The watched folder is taking too long. Check its disk or network connection."
                    .into(),
            );
        }
        let busy = self.busy.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        if self
            .send
            .try_send(Box::new(move || {
                let answer = work();
                busy.store(false, Ordering::SeqCst);
                let _ = send.send(answer);
            }))
            .is_err()
        {
            self.busy.store(false, Ordering::SeqCst);
            return Err(UNAVAILABLE.into());
        }
        tokio::time::timeout(Duration::from_secs(2), receive)
            .await
            .map_err(|_| SLOW)?
            .map_err(|_| UNAVAILABLE)?
    }
}

pub(crate) fn resolve(path: &Path, data: &Path) -> Result<std::path::PathBuf, String> {
    let resolved = std::fs::canonicalize(path).map_err(|_| UNAVAILABLE)?;
    super::outside_data(&resolved, data)?;
    let _ = directory(&resolved)?;
    Ok(resolved)
}

pub(crate) fn directory(path: &Path) -> Result<File, String> {
    #[cfg(unix)]
    {
        use rustix::fs::{open, openat, Mode, OFlags};
        let mut dir = open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| UNAVAILABLE)?;
        for component in path.components() {
            match component {
                Component::RootDir => {}
                Component::Normal(name) => {
                    dir = openat(
                        &dir,
                        name,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(|_| UNAVAILABLE)?;
                }
                _ => return Err(UNAVAILABLE.into()),
            }
        }
        Ok(File::from(dir))
    }
    #[cfg(not(unix))]
    {
        let mut checked = std::path::PathBuf::new();
        for component in path.components() {
            checked.push(component);
            // A verbatim drive prefix from canonicalize is not a complete path
            // until its root component has been appended.
            if matches!(component, std::path::Component::Prefix(_)) {
                continue;
            }
            let meta = std::fs::symlink_metadata(&checked).map_err(|_| UNAVAILABLE)?;
            if meta.is_symlink() || !meta.is_dir() {
                return Err(UNAVAILABLE.into());
            }
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x02200000);
        options.open(path).map_err(|_| UNAVAILABLE.into())
    }
}
fn open_file(path: &Path, name: &str) -> Result<File, String> {
    let dir = directory(path)?;
    #[cfg(unix)]
    {
        use rustix::fs::{openat, Mode, OFlags};
        openat(
            dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|_| UNAVAILABLE.into())
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        let path = path.join(name);
        let meta = std::fs::symlink_metadata(&path).map_err(|_| UNAVAILABLE)?;
        if meta.is_symlink() || !meta.is_file() {
            return Err(UNAVAILABLE.into());
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x00200000); // Open the reparse point itself.
        options.open(path).map_err(|_| UNAVAILABLE.into())
    }
}
pub(crate) fn allowed(name: &str) -> bool {
    name.len() <= 196
        && !name.starts_with(['.', '~'])
        && !name.to_ascii_lowercase().starts_with("tmp")
        && !name.to_ascii_lowercase().starts_with("temporary")
        && !name.chars().any(char::is_control)
        && !name.contains(['/', '\\', ':'])
        && crate::upload::ModelKind::from_name(Path::new(name)).is_some()
}
fn too_many_entries() -> String {
    "Too many files in the watched folder. Split them into smaller folders.".into()
}
pub(crate) fn scan(path: &Path, data: &Path) -> Result<Vec<Seen>, String> {
    super::outside_data(path, data)?;
    let dir = directory(path)?;
    if dir
        .metadata()
        .map_err(|_| UNAVAILABLE)?
        .permissions()
        .readonly()
    {
        return Err(UNAVAILABLE.into());
    }
    let mut files = Vec::new();
    #[cfg(unix)]
    let names = {
        let entries = rustix::fs::Dir::read_from(&dir).map_err(|_| UNAVAILABLE)?;
        let mut names = Vec::new();
        for (number, entry) in entries.enumerate() {
            if number >= MAX_RECORDS * 4 + 2 {
                return Err(too_many_entries());
            }
            let entry = entry.map_err(|_| UNAVAILABLE)?;
            if let Ok(name) = entry.file_name().to_str() {
                if allowed(name) {
                    names.push(name.to_owned());
                }
            }
        }
        names
    };
    #[cfg(not(unix))]
    let names = {
        let entries = std::fs::read_dir(path).map_err(|_| UNAVAILABLE)?;
        let mut names = Vec::new();
        for (number, entry) in entries.enumerate() {
            if number >= MAX_RECORDS * 4 {
                return Err(too_many_entries());
            }
            let entry = entry.map_err(|_| UNAVAILABLE)?;
            if !entry.file_type().map_err(|_| UNAVAILABLE)?.is_file() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                if allowed(name) {
                    names.push(name.to_owned());
                }
            }
        }
        names
    };
    for name in names {
        // Listing must not open an export: Windows exporters can deny sharing while
        // still allowing its name and metadata to be observed as waiting.
        let meta = match std::fs::symlink_metadata(path.join(&name)) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(UNAVAILABLE.into()),
        };
        if !meta.is_file() || meta.is_symlink() {
            continue;
        }
        if files.len() >= MAX_FILES {
            return Err(
                "More than 256 waiting files. Remove some files before adding more.".into(),
            );
        }
        files.push(Seen {
            name,
            stamp: Stamp::of(&meta)?,
        });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}
#[derive(Debug)]
pub(crate) enum ReadError {
    Temporary(String),
    Permanent(String),
}
impl ReadError {
    #[cfg(test)]
    pub fn reason(&self) -> &str {
        match self {
            Self::Temporary(reason) | Self::Permanent(reason) => reason,
        }
    }
}
fn temporary(reason: impl Into<String>) -> ReadError {
    ReadError::Temporary(reason.into())
}
#[derive(Debug)]
pub(crate) struct ReadFile {
    pub bytes: Vec<u8>,
    pub hash: String,
    pub identity: (u64, u64),
}
fn identity(file: &File) -> Result<(u64, u64), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let meta = file.metadata().map_err(|_| UNAVAILABLE)?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let info = winapi_util::file::information(file).map_err(|_| UNAVAILABLE)?;
        Ok((info.volume_serial_number(), info.file_index()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(UNAVAILABLE.into())
    }
}
pub(crate) fn folder_identity(path: &Path) -> Result<(u64, u64), String> {
    identity(&directory(path)?)
}
pub(crate) fn read(
    path: &Path,
    file: &Seen,
    limit: u64,
    progress: &tokio::sync::watch::Sender<std::time::Instant>,
    cancel: &AtomicBool,
) -> Result<ReadFile, ReadError> {
    if file.stamp.size > limit {
        return Err(ReadError::Permanent(
            "The file is too big. Choose a smaller file within the service upload limit.".into(),
        ));
    }
    let mut opened = open_file(path, &file.name).map_err(temporary)?;
    if Stamp::of(&opened.metadata().map_err(|_| temporary(UNAVAILABLE))?).map_err(temporary)?
        != file.stamp
    {
        return Err(temporary(CHANGED));
    }
    let original = identity(&opened).map_err(temporary)?;
    let bytes = read_chunks(&mut opened, limit, progress, cancel)?;
    let after = open_file(path, &file.name).map_err(temporary)?;
    if Stamp::of(&after.metadata().map_err(|_| temporary(UNAVAILABLE))?).map_err(temporary)?
        != file.stamp
        || identity(&after).map_err(temporary)? != original
        || bytes.len() as u64 != file.stamp.size
    {
        return Err(temporary(CHANGED));
    }
    let hash = crate::safety::hash(&bytes);
    Ok(ReadFile {
        bytes,
        hash,
        identity: original,
    })
}
pub(crate) fn read_chunks(
    reader: &mut impl std::io::Read,
    limit: u64,
    progress: &tokio::sync::watch::Sender<std::time::Instant>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ReadError> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 64 << 10];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(temporary(SLOW));
        }
        let count = reader
            .read(&mut chunk)
            .map_err(|_| temporary(UNAVAILABLE))?;
        if cancel.load(Ordering::SeqCst) {
            return Err(temporary(SLOW));
        }
        if count == 0 {
            return Ok(bytes);
        }
        if (bytes.len() as u64).saturating_add(count as u64) > limit {
            return Err(temporary(CHANGED));
        }
        bytes.extend_from_slice(chunk.get(..count).ok_or_else(|| temporary(UNAVAILABLE))?);
        progress.send_replace(std::time::Instant::now());
    }
}
pub(crate) fn refuse(path: &Path, name: &str, reason: &str) -> Result<(), String> {
    let dir = directory(path)?;
    let name = format!("{name}.not-queued.txt");
    let temporary = format!(".inbox-{}", crate::new_job_id()?);
    #[cfg(unix)]
    {
        use rustix::fs::{openat, renameat, unlinkat, AtFlags, Mode, OFlags};
        use std::io::Write as _;
        let fd = openat(
            &dir,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|_| UNAVAILABLE)?;
        let mut file = File::from(fd);
        let result = file
            .write_all(format!("{reason}\n").as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let result = result.map_err(|_| UNAVAILABLE).and_then(|()| {
            renameat(&dir, temporary.as_str(), &dir, name.as_str()).map_err(|_| UNAVAILABLE)
        });
        if result.is_err() {
            let _ = unlinkat(&dir, temporary.as_str(), AtFlags::empty());
        }
        result.map_err(str::to_owned)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        let pending =
            crate::private_write::Pending::create(&path.join(temporary), &format!("{reason}\n"))
                .map_err(|_| UNAVAILABLE)?;
        pending
            .rename(&path.join(name))
            .map_err(|_| UNAVAILABLE.into())
    }
}

pub(crate) fn clear_refusal(path: &Path, name: &str) -> Result<(), String> {
    let dir = directory(path)?;
    let name = format!("{name}.not-queued.txt");
    #[cfg(unix)]
    {
        match rustix::fs::unlinkat(&dir, name.as_str(), rustix::fs::AtFlags::empty()) {
            Ok(()) => Ok(()),
            Err(e) if e == rustix::io::Errno::NOENT => Ok(()),
            Err(_) => Err(UNAVAILABLE.into()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        match std::fs::remove_file(path.join(name)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(UNAVAILABLE.into()),
        }
    }
}
pub(crate) fn move_queued(path: &Path, file: &Seen, original: (u64, u64)) -> Result<(), String> {
    // The completed read already checked the contents. Reopen only to verify size,
    // time and file identity, rather than reading and hashing up to 200 MiB again.
    let opened = open_file(path, &file.name)?;
    if Stamp::of(&opened.metadata().map_err(|_| UNAVAILABLE)?)? != file.stamp
        || identity(&opened)? != original
    {
        return Err(CHANGED.into());
    }
    let dir = directory(path)?;
    let name = format!("{}-{}", crate::new_job_id()?, file.name);
    #[cfg(unix)]
    {
        use rustix::fs::{mkdirat, openat, renameat, Mode, OFlags};
        match mkdirat(&dir, "queued", Mode::RUSR | Mode::WUSR | Mode::XUSR) {
            Ok(()) => {}
            Err(e) if e == rustix::io::Errno::EXIST => {}
            Err(_) => return Err(UNAVAILABLE.into()),
        }
        let destination = openat(
            &dir,
            "queued",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| UNAVAILABLE)?;
        renameat(&dir, file.name.as_str(), &destination, name.as_str())
            .map_err(|_| UNAVAILABLE.into())
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        let destination = path.join("queued");
        match std::fs::create_dir(&destination) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(UNAVAILABLE.into()),
        }
        let _dir = directory(&destination)?;
        std::fs::rename(path.join(&file.name), destination.join(name))
            .map_err(|_| UNAVAILABLE.into())
    }
}
