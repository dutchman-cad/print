//! Restore writes stay in the resolved parent even if supplied aliases change later.
use super::*;
use std::fs::File;

pub(super) struct Destination {
    target: PathBuf,
    scratch: Option<PathBuf>,
    #[cfg(unix)]
    parent: File,
    #[cfg(unix)]
    directory: Option<File>,
    #[cfg(unix)]
    files: Vec<String>,
    #[cfg(unix)]
    folders: std::collections::BTreeSet<String>,
    // Denying delete sharing pins every resolved ancestor against rename on Windows.
    #[cfg(windows)]
    _parents: Vec<File>,
}
impl Destination {
    pub(super) fn resolve(target: &Path) -> Result<Self> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = std::fs::canonicalize(parent)
            .map_err(|_| "Create the parent folder first, then restore again.")?;
        let leaf = target.file_name().ok_or(INVALID)?;
        let target = parent.join(leaf);
        #[cfg(unix)]
        let parent = {
            // Open each component without following links after canonicalization.
            use rustix::fs::{open, openat, Mode, OFlags};
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut fd = open("/", flags, Mode::empty()).map_err(|_| IO)?;
            for part in parent.components() {
                if let std::path::Component::Normal(name) = part {
                    fd = openat(&fd, name, flags, Mode::empty()).map_err(|_| IO)?;
                }
            }
            File::from(fd)
        };
        #[cfg(windows)]
        let parents = {
            use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
            let mut handles = Vec::new();
            for path in parent.ancestors() {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(3)
                    .custom_flags(0x02000000 | 0x00200000)
                    .open(path)
                    .map_err(|_| IO)?;
                let meta = file.metadata().map_err(|_| IO)?;
                if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                    return Err(IO.into());
                }
                handles.push(file);
            }
            handles
        };
        Ok(Self {
            target,
            scratch: None,
            #[cfg(unix)]
            parent,
            #[cfg(unix)]
            directory: None,
            #[cfg(unix)]
            files: Vec::new(),
            #[cfg(unix)]
            folders: std::collections::BTreeSet::new(),
            #[cfg(windows)]
            _parents: parents,
        })
    }
    pub(super) fn target(&self) -> &Path {
        &self.target
    }
    pub(super) fn empty(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use rustix::fs::{openat, Dir, Mode, OFlags};
            let leaf = self.target.file_name().ok_or(INVALID)?;
            let fd = match openat(
                &self.parent,
                leaf,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::NOENT) => return Ok(()),
                Err(_) => return Err("Restore needs a new or empty folder whose final name is not a link. Choose another --data-dir.".into()),
            };
            let entries = Dir::read_from(&fd).map_err(|_| IO)?;
            for entry in entries {
                let entry = entry.map_err(|_| IO)?;
                if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                    return Err("The restore folder is not empty or a service uses it. Stop that service and choose a new or empty --data-dir.".into());
                }
            }
            Ok(())
        }
        #[cfg(not(unix))]
        restore::empty(&self.target)
    }
    pub(super) fn stage(&mut self) -> Result<()> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| IO)?;
        let leaf = format!(".print-backup-{}", crate::safety::hash(&random));
        let path = self.target.parent().ok_or(INVALID)?.join(&leaf);
        #[cfg(unix)]
        {
            use rustix::fs::{mkdirat, openat, Mode, OFlags};
            mkdirat(&self.parent, leaf.as_str(), Mode::from_raw_mode(0o700)).map_err(|_| IO)?;
            self.scratch = Some(path);
            let fd = openat(
                &self.parent,
                leaf.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| IO)?;
            self.directory = Some(File::from(fd));
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir(&path).map_err(|_| IO)?;
            self.scratch = Some(path);
        }
        Ok(())
    }
    pub(super) fn file(&mut self, name: &str) -> Result<File> {
        container::name(name)?;
        #[cfg(unix)]
        {
            use rustix::fs::{mkdirat, openat, Mode, OFlags};
            let mut dir = self
                .directory
                .as_ref()
                .ok_or(IO)?
                .try_clone()
                .map_err(|_| IO)?;
            let mut prefix = String::new();
            let mut parts = name.split('/').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    let file = crate::private_write::create_at(&dir, part).map_err(|_| IO)?;
                    self.files.push(name.to_owned());
                    return Ok(file);
                }
                match mkdirat(&dir, part, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(_) => return Err(IO.into()),
                }
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                self.folders.insert(prefix.clone());
                let fd = openat(
                    &dir,
                    part,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| IO)?;
                dir = File::from(fd);
            }
            Err(INVALID.into())
        }
        #[cfg(not(unix))]
        {
            let path = self.scratch.as_ref().ok_or(IO)?.join(name);
            std::fs::create_dir_all(path.parent().ok_or(INVALID)?).map_err(|_| IO)?;
            crate::private_write::Pending::create(&path, "")
                .map_err(|_| IO)?
                .keep();
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .map_err(|_| IO.into())
        }
    }
    pub(super) fn publish(&mut self) -> Result<()> {
        self.empty()?;
        let scratch = self.scratch.as_ref().ok_or(IO)?;
        #[cfg(unix)]
        rustix::fs::renameat(
            &self.parent,
            scratch.file_name().ok_or(IO)?,
            &self.parent,
            self.target.file_name().ok_or(IO)?,
        )
        .map_err(|_| "Cannot put the restored folder in place. Choose a new or empty --data-dir and try again.")?;
        #[cfg(not(unix))]
        {
            if self.target.exists() {
                std::fs::remove_dir(&self.target).map_err(|_| IO)?;
            }
            std::fs::rename(scratch, &self.target).map_err(|_| "Cannot put the restored folder in place. Choose a new or empty --data-dir and try again.")?;
        }
        self.scratch = None;
        Ok(())
    }
}
impl Drop for Destination {
    fn drop(&mut self) {
        let Some(scratch) = &self.scratch else {
            return;
        };
        #[cfg(unix)]
        {
            use rustix::fs::{unlinkat, AtFlags};
            if let Some(dir) = &self.directory {
                for name in &self.files {
                    let _ = unlinkat(dir, name.as_str(), AtFlags::empty());
                }
                for name in self.folders.iter().rev() {
                    let _ = unlinkat(dir, name.as_str(), AtFlags::REMOVEDIR);
                }
            }
            if let Some(leaf) = scratch.file_name() {
                let _ = unlinkat(&self.parent, leaf, AtFlags::REMOVEDIR);
            }
        }
        #[cfg(not(unix))]
        let _ = std::fs::remove_dir_all(scratch);
    }
}
