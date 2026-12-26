//! Bounded filesystem work on dedicated threads, never Tokio's shutdown pool.
use super::{MAX_FILES, MAX_RECORDS};
use serde::{Deserialize, Serialize};
use std::fs::{File, Metadata};
use std::io::Read as _;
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
}
impl Stamp {
    fn of(meta: &Metadata) -> Result<Self, String> {
        if !meta.is_file() {
            return Err(UNAVAILABLE.into());
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().map_err(|_| UNAVAILABLE)?,
        })
    }
}
#[derive(Clone)]
pub(crate) struct Seen {
    pub name: String,
    pub stamp: Stamp,
}

/// At most one operation per folder, even after a timeout. A hung filesystem cannot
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
        // The directory handle and O_NOFOLLOW also close the rename-to-link race.
        #[cfg(unix)]
        let file = {
            use rustix::fs::{openat, Mode, OFlags};
            match openat(
                &dir,
                name.as_str(),
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => File::from(fd),
                Err(_) => continue,
            }
        };
        #[cfg(not(unix))]
        let file = match open_file(path, &name) {
            Ok(file) => file,
            Err(_) => continue,
        };
        let meta = file.metadata().map_err(|_| UNAVAILABLE)?;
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
pub(crate) fn read(path: &Path, file: &Seen, limit: u64) -> Result<Vec<u8>, String> {
    if file.stamp.size > limit {
        return Err(
            "The file is too big. Choose a smaller file within the service upload limit.".into(),
        );
    }
    let opened = open_file(path, &file.name)?;
    if Stamp::of(&opened.metadata().map_err(|_| UNAVAILABLE)?)? != file.stamp {
        return Err(CHANGED.into());
    }
    let mut bytes = Vec::new();
    opened
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 > limit {
        return Err(CHANGED.into());
    }
    let after = open_file(path, &file.name)?;
    if Stamp::of(&after.metadata().map_err(|_| UNAVAILABLE)?)? != file.stamp
        || bytes.len() as u64 != file.stamp.size
    {
        return Err(CHANGED.into());
    }
    Ok(bytes)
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
pub(crate) fn move_queued(path: &Path, file: &Seen, hash: &str, limit: u64) -> Result<(), String> {
    if crate::safety::hash(&read(path, file, limit)?) != hash {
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
