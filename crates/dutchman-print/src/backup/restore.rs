use super::*;
use std::io::{Seek as _, SeekFrom, Write as _};

// Every artifact is owned by this operation and removed on all error paths.
pub(super) struct Scratch {
    path: PathBuf,
    directory: bool,
    pending: Option<crate::private_write::Pending>,
}
impl Scratch {
    fn path(target: &Path) -> Result<PathBuf> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| IO)?;
        let name = format!(".print-backup-{}", crate::safety::hash(&random));
        Ok(target.parent().unwrap_or(Path::new(".")).join(name))
    }
    pub(super) fn file(target: &Path) -> Result<Self> {
        let path = Self::path(target)?;
        // Use the shared private writer for private permissions and cleanup on signals.
        let pending = crate::private_write::Pending::create(&path, "").map_err(|_| IO)?;
        Ok(Self {
            path,
            directory: false,
            pending: Some(pending),
        })
    }
    pub(super) fn open(&self) -> Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(|_| IO.into())
    }
    pub(super) fn publish_file(&mut self, target: &Path) -> Result<()> {
        // Atomic no-replace publication on Unix and Windows, including when a competing
        // creator appears after the existence check. Both names are on the same filesystem.
        let pending = self.pending.take().ok_or(IO)?;
        pending.publish_new(target, |source, target| {
            #[cfg(target_os = "linux")]
            { rustix::fs::renameat_with(rustix::fs::CWD, source, rustix::fs::CWD, target,
                rustix::fs::RenameFlags::NOREPLACE).map_err(std::io::Error::from) }
            #[cfg(not(target_os = "linux"))]
            { std::fs::hard_link(source, target) }
        }).map_err(|_| "Cannot publish the backup without replacing a file. Choose a new name on a filesystem that supports atomic publication.".into())
    }

    fn directory(target: &Path) -> Result<Self> {
        let path = Self::path(target)?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|_| IO)?;
        Ok(Self {
            path,
            directory: true,
            pending: None,
        })
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if self.directory {
            let _ = std::fs::remove_dir_all(&self.path);
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
fn empty(target: &Path) -> Result<()> {
    // Check all existing ancestors; never follow a supplied link into another folder.
    let full = std::path::absolute(target).map_err(|_| IO)?;
    for ancestor in full.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(meta) if !meta.is_dir() => return Err("Restore needs a new or empty folder without links in its path. Choose another --data-dir.".into()),
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(_) => return Err(IO.into()),
        }
    }
    match std::fs::read_dir(target) {
        Ok(mut entries) => match entries.next() {
            Some(Ok(_)) => Err("The restore folder is not empty or a service uses it. Stop that service and choose a new or empty --data-dir.".into()),
            Some(Err(_)) => Err(IO.into()),
            None => Ok(()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(IO.into()),
    }
}
pub(super) fn restore(source: &Path, target: &Path) -> Result<Report> {
    empty(target)?;
    let mut source = container::open(source)?;
    let index = container::index(&mut source)?;
    let offset = source.stream_position().map_err(|_| IO)?;
    // Verify the entire container before creating a directory or writing a byte.
    let contents = container::payloads(&mut source, &index, |_, _| Ok(()))?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = std::fs::canonicalize(parent)
        .map_err(|_| "Create the parent folder first, then restore again.")?;
    let target = parent.join(target.file_name().ok_or(INVALID)?);
    let scratch = Scratch::directory(&target)?;
    source.seek(SeekFrom::Start(offset)).map_err(|_| IO)?;
    container::payloads(&mut source, &index, |entry, bytes| {
        let bytes = relocate(entry, bytes, &index.source_data_dir, &target)?;
        let path = scratch.path.join(&entry.name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| IO)?;
        }
        crate::private_write::Pending::create(&path, "")
            .map_err(|_| IO)?
            .keep();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|_| IO)?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| IO.to_owned())
    })?;
    empty(&target)?;
    #[cfg(windows)]
    if target.exists() {
        std::fs::remove_dir(&target).map_err(|_| IO)?;
    }
    std::fs::rename(&scratch.path, &target).map_err(|_| {
        "Cannot put the restored folder in place. Choose a new or empty --data-dir and try again."
    })?;
    Ok(Report { index, contents })
}

fn relocate(entry: &Entry, bytes: &[u8], old: &Path, new: &Path) -> Result<Vec<u8>> {
    // Only the documented local-path slots are relocated. Remote paths, arbitrary strings,
    // attempt marks, Stop receipts, history and confirmation ledgers stay byte-for-byte.
    let name = entry.name.as_str();
    let safety = name == "safety.json"
        || (name.starts_with("simulation-") && name.ends_with(".safety.json"));
    let jobs = name == "jobs.json"
        || (name.starts_with("simulation-") && name.ends_with(".printers.json"));
    let saved = name == "saved.json";
    if !safety && !jobs && !saved {
        return Ok(bytes.to_vec());
    }
    container::json_limits(bytes)?;
    let mut value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let map = value.as_object_mut().ok_or(INVALID)?;
    if safety {
        // These fields are not saved by current Print. Strip them even from an older archive.
        for key in ["cleared", "clearance", "beds", "bed_reasons"] {
            map.remove(key);
        }
        if let Some(reviews) = map
            .get_mut("reviews")
            .and_then(serde_json::Value::as_object_mut)
        {
            for review in reviews.values_mut() {
                move_path(review.get_mut("path"), old, new)?;
            }
        }
    } else {
        for record in map.values_mut() {
            move_path(
                record.get_mut(if saved { "preview" } else { "path" }),
                old,
                new,
            )?;
        }
    }
    serde_json::to_vec(&value).map_err(|_| INVALID.into())
}
fn move_path(value: Option<&mut serde_json::Value>, old: &Path, new: &Path) -> Result<()> {
    if let Some(value) = value {
        if let Some(path) = value.as_str() {
            let source = old.to_str().ok_or(INVALID)?.replace('\\', "/");
            let portable = path.replace('\\', "/");
            if let Some(relative) =
                portable.strip_prefix(&format!("{}/", source.trim_end_matches('/')))
            {
                container::name(relative)?;
                *value =
                    serde_json::Value::String(new.join(relative).to_str().ok_or(INVALID)?.into());
            }
        }
    }
    Ok(())
}
