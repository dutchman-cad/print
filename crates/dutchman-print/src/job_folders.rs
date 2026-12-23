//! The service's job folders: none is left behind by an upload that never finished.
use super::App;
use crate::backend::Backend as _;
use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Written into each folder the service makes. The start-up sweep removes no folder without it,
/// so folders of the command line, which can share the data folder, are never touched.
pub(super) const MARKER: &str = "service-job";
const MAX_ENTRIES: usize = 100_000;
const MAX_STATE: u64 = 16 << 20;

/// Removes a new job's folder if its upload is dropped before the job is saved, such as when
/// the sender goes away. Work that may still write there holds a copy until it ends.
pub(super) struct Unfinished {
    app: Arc<App>,
    id: String,
    dir: PathBuf,
    kept: AtomicBool,
}
impl Unfinished {
    pub(super) fn new(app: Arc<App>, id: &str, dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            app,
            id: id.into(),
            dir: dir.into(),
            kept: AtomicBool::new(false),
        })
    }
    /// The job is saved, or its folder was already removed.
    pub(super) fn keep(&self) {
        self.kept.store(true, Ordering::SeqCst);
    }
}
impl Drop for Unfinished {
    fn drop(&mut self) {
        if self.kept.load(Ordering::SeqCst) {
            return;
        }
        // Without a runtime the service is ending; the next start removes the folder.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (app, id, dir) = (self.app.clone(), self.id.clone(), self.dir.clone());
        runtime.spawn(async move {
            let _ = app.backend.forget(&id).await;
            let _ = tokio::fs::remove_dir_all(&dir).await;
        });
    }
}

/// Folders of service jobs that no saved state mentions, left by a service that was ended in
/// the middle of an upload. Empty unless every state file could be read completely.
pub(super) fn orphans(data: &Path) -> Vec<PathBuf> {
    find(data).unwrap_or_default()
}

fn find(data: &Path) -> Option<Vec<PathBuf>> {
    // Without the list of jobs there is no telling what is still wanted.
    if !data.join("saved.json").symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut folders = HashSet::new();
    let mut states = Vec::new();
    for (count, entry) in std::fs::read_dir(data).ok()?.enumerate() {
        if count >= MAX_ENTRIES {
            return None;
        }
        let entry = entry.ok()?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.ends_with(".json") {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            // A copy set aside as damaged is no longer state: it keeps what it mentions.
            states.push((entry.path(), name.ends_with(".damaged.json")));
        } else if crate::validate_job_id(&name).is_ok()
            // Neither check follows a link.
            && entry.file_type().ok()?.is_dir()
            && entry
                .path()
                .join(MARKER)
                .symlink_metadata()
                .is_ok_and(|marker| marker.is_file())
        {
            folders.insert(name);
        }
    }
    for (state, damaged) in states {
        let mut bytes = Vec::new();
        std::fs::File::open(state)
            .ok()?
            .take(MAX_STATE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_STATE {
            return None;
        }
        if !damaged {
            serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).ok()?;
        }
        // Any mention keeps a folder, whether as an id or inside a path.
        for id in bytes.windows(32) {
            if let Ok(id) = std::str::from_utf8(id) {
                folders.remove(id);
            }
        }
    }
    Some(folders.into_iter().map(|id| data.join(id)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(data: &Path, digit: char, marked: bool) -> PathBuf {
        let dir = data.join(digit.to_string().repeat(32));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("input.gcode"), "G1 X1\n").unwrap();
        if marked {
            std::fs::write(dir.join(MARKER), "").unwrap();
        }
        dir
    }
    fn state(data: &Path, name: &str, text: String) {
        std::fs::write(data.join(name), text).unwrap();
    }
    fn id(digit: char) -> String {
        digit.to_string().repeat(32)
    }

    #[test]
    fn only_unmentioned_marked_job_folders_are_found() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let orphan = folder(data, 'a', true);
        for digit in ['b', 'c', 'd', 'e', 'f', '1'] {
            folder(data, digit, true);
        }
        // Made by the command line or anyone else.
        folder(data, '2', false);
        std::fs::create_dir(data.join("not-a-job")).unwrap();
        std::fs::write(data.join("not-a-job").join(MARKER), "").unwrap();
        std::fs::write(data.join(id('3')), "a file").unwrap();
        state(
            data,
            "saved.json",
            format!(r#"{{"{}":{{"created":1,"files":"{}"}}}}"#, id('b'), id('c')),
        );
        state(
            data,
            "queue.json",
            format!(r#"[{{"job":"{}","prepared":"{}"}}]"#, id('d'), id('e')),
        );
        // A running job's file, in a state file of either program.
        state(
            data,
            "jobs.json",
            format!(r#"{{"x":{{"path":"/data/{}/input.gcode"}}}}"#, id('f')),
        );
        state(data, "simulation-1.json", format!(r#"["{}"]"#, id('1')));
        assert_eq!(orphans(data), [orphan]);
    }

    #[test]
    fn nothing_is_found_unless_all_state_can_be_read() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let orphan = folder(data, 'a', true);
        // No list of jobs.
        assert!(orphans(data).is_empty());
        state(data, "saved.json", "{}".into());
        assert_eq!(orphans(data), [orphan]);
        for name in ["saved.json", "queue.json", "safety.json", "other.json"] {
            state(data, name, "{\"cut off".into());
            assert!(orphans(data).is_empty(), "{name}");
            state(data, name, "{}".into());
        }
        state(data, "history-pending.damaged.json", "{\"cut off".into());
        assert_eq!(orphans(data).len(), 1);
        std::fs::create_dir(data.join("jobs.json")).unwrap();
        assert!(orphans(data).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_never_found() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let data = root.path();
        state(data, "saved.json", "{}".into());
        let target = folder(outside.path(), 'a', true);
        std::os::unix::fs::symlink(&target, data.join(id('a'))).unwrap();
        // A linked marker does not mark a folder either.
        let plain = folder(data, 'b', false);
        std::os::unix::fs::symlink(target.join(MARKER), plain.join(MARKER)).unwrap();
        assert!(orphans(data).is_empty());
    }
}
