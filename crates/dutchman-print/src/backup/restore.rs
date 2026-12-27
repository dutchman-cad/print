use super::*;
use std::io::{Seek as _, SeekFrom, Write as _};

// Every artifact is owned by this operation and removed on all error paths.
pub(super) struct Scratch {
    path: PathBuf,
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
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
#[cfg(not(unix))]
pub(super) fn empty(target: &Path) -> Result<()> {
    #[cfg(windows)]
    if let Ok(meta) = target.symlink_metadata() {
        use std::os::windows::fs::MetadataExt as _;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Restore needs a new or empty folder whose final name is not a link. Choose another --data-dir.".into());
        }
    }
    match target.symlink_metadata() {
        Ok(meta) if !meta.is_dir() => return Err("Restore needs a new or empty folder whose final name is not a link. Choose another --data-dir.".into()),
        Ok(_) => {},
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(IO.into()),
    }
    match std::fs::read_dir(target) {
        Ok(mut entries) => match entries.next() {
            Some(Ok(_)) => Err("The restore folder is not empty or a service uses it. Stop that service and choose a new or empty --data-dir.".into()),
            Some(Err(_)) => Err(IO.into()),
            None => Ok(()),
        },
        Err(_) => Err(IO.into()),
    }
}
pub(super) fn restore(source: &Path, target: &Path) -> Result<Report> {
    // Resolve supplied parent aliases once, then pin that directory for all writes and
    // publication. A later replacement of an alias cannot redirect the operation.
    let mut destination = destination::Destination::resolve(target)?;
    destination.empty()?;
    let mut source = container::open(source)?;
    let index = container::index(&mut source)?;
    let offset = source.stream_position().map_err(|_| IO)?;
    // Verify the entire container before creating a directory or writing a byte.
    let contents = container::payloads(&mut source, &index, |entry, reader| {
        container::copy(entry, reader, &mut std::io::sink())
    })?;
    destination.stage()?;
    source.seek(SeekFrom::Start(offset)).map_err(|_| IO)?;
    container::payloads(&mut source, &index, |entry, reader| {
        let mut file = destination.file(&entry.name)?;
        let bytes = if container::interpreted_limit(&entry.name).is_some() {
            let bytes = container::copy(entry, reader, &mut std::io::sink())?;
            let relocated = relocate(entry, &bytes, &index.source_data_dir, destination.target())?;
            file.write_all(&relocated).map_err(|_| IO)?;
            bytes
        } else {
            container::copy(entry, reader, &mut file)?
        };
        file.sync_all().map_err(|_| IO)?;
        Ok(bytes)
    })?;
    destination.publish()?;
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
    let kept = name == "kept-files/index.json";
    if !safety && !jobs && !saved && !kept {
        return Ok(bytes.to_vec());
    }
    container::json_limits(bytes)?;
    let mut value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let map = value.as_object_mut().ok_or(INVALID)?;
    if kept {
        if let Some(recipes) = map
            .get_mut("recipes")
            .and_then(serde_json::Value::as_object_mut)
        {
            for recipe in recipes.values_mut() {
                move_path(recipe.get_mut("input"), old, new)?;
            }
        }
    } else if safety {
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
                if let Some(project) = review.get_mut("project") {
                    move_path(project.get_mut("data"), old, new)?;
                }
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
            if portable.trim_end_matches('/') == source.trim_end_matches('/') {
                *value = serde_json::Value::String(new.to_str().ok_or(INVALID)?.into());
                return Ok(());
            }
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
