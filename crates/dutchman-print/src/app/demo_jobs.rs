//! Sets the demo's finished jobs aside when a real printer takes its place.
//!
//! Real printers cannot load simulated jobs. The files are moved, never deleted, and only while
//! this process holds the service lock and no service is running.
use std::io::Read as _;
use std::path::{Path, PathBuf};

const MAX_STATE: u64 = 16 << 20;
/// `jobs.json` goes last: until it has moved, the next start still finds the rest to do.
const FILES: [&str; 6] = [
    "saved.json",
    "queue.json",
    "safety.json",
    "history-pending.json",
    "history.jsonl",
    "jobs.json",
];

/// The moved files, so that a start that fails can put them back.
pub(super) struct Aside(Vec<(PathBuf, PathBuf)>);

impl Aside {
    pub(super) fn put_back(self) -> Result<(), String> {
        let mut left = false;
        for (from, to) in self.0.into_iter().rev() {
            left |= std::fs::rename(&to, &from).is_err();
        }
        if left {
            return Err("Some simulated jobs could not be put back. They are in a simulated-jobs folder in the data folder.".into());
        }
        Ok(())
    }
}

/// True only when every saved job was written by the simulated backend. Anything unclear is
/// left where it is, so a real printer's jobs are never moved.
fn all_simulated(data: &Path) -> bool {
    let Ok(file) = std::fs::File::open(data.join("jobs.json")) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(MAX_STATE + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_STATE {
        return false;
    }
    let Ok(jobs) =
        serde_json::from_slice::<std::collections::BTreeMap<String, serde_json::Value>>(&bytes)
    else {
        return false;
    };
    !jobs.is_empty()
        && jobs.values().all(|job| {
            job.get("elapsed").is_some()
                && job.get("digest").is_none()
                && job.get("path").is_none()
                && job.get("attempted").is_none()
        })
}

/// Moves the demo's jobs into a folder of their own. `None` when there are none.
pub(super) fn set_aside(data: &Path) -> Result<Option<Aside>, String> {
    if !all_simulated(data) {
        return Ok(None);
    }
    let failed = || {
        format!("Cannot set the simulated jobs in {} aside. Check the folder's permissions and free space, then try again.", data.display())
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let folder = (0..100)
        .map(|count| data.join(format!("simulated-jobs-{stamp}-{count}")))
        .find(|folder| folder.symlink_metadata().is_err())
        .ok_or_else(failed)?;
    super::files::private_dir(&folder)?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(data).map_err(|_| failed())? {
        let entry = entry.map_err(|_| failed())?;
        // Only job folders that a service made. The command line's jobs stay.
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| crate::validate_job_id(name).is_ok())
            && entry
                .path()
                .join(crate::server::job_folders::MARKER)
                .is_file()
        {
            names.push(entry.file_name());
        }
    }
    names.extend(FILES.iter().map(Into::into));
    let mut moved = Aside(Vec::new());
    for name in names {
        let (from, to) = (data.join(&name), folder.join(&name));
        match std::fs::rename(&from, &to) {
            Ok(()) => moved.0.push((from, to)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                moved.put_back()?;
                return Err(failed());
            }
        }
    }
    Ok(Some(moved))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMULATED: &str = r#"{"a":{"job":{},"created":{},"elapsed":{},"since":null}}"#;

    #[test]
    fn simulated_jobs_move_whole_and_can_come_back() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let job = data.join("a".repeat(32));
        std::fs::create_dir(&job).unwrap();
        std::fs::write(job.join(crate::server::job_folders::MARKER), "").unwrap();
        let other = data.join("b".repeat(32));
        std::fs::create_dir(&other).unwrap();
        for name in ["saved.json", "history.jsonl", "confirmations.json"] {
            std::fs::write(data.join(name), name).unwrap();
        }
        std::fs::write(data.join("jobs.json"), SIMULATED).unwrap();
        let aside = set_aside(data).unwrap().unwrap();
        for name in ["saved.json", "history.jsonl", "jobs.json"] {
            assert!(!data.join(name).exists(), "{name}");
        }
        assert!(!job.exists());
        // Used confirmations stay used, and the command line's folders stay.
        assert!(data.join("confirmations.json").exists() && other.exists());
        assert!(set_aside(data).unwrap().is_none());
        aside.put_back().unwrap();
        assert_eq!(
            std::fs::read_to_string(data.join("jobs.json")).unwrap(),
            SIMULATED
        );
        assert!(job.exists() && data.join("saved.json").exists());
    }

    #[test]
    fn anything_but_simulated_jobs_stays() {
        let real = r#"{"job":{},"path":"p","digest":"d","attempted":true}"#;
        for text in [
            "{}".to_owned(),
            "not json".to_owned(),
            format!(r#"{{"a":{real}}}"#),
            format!(r#"{{"a":{{"job":{{}},"elapsed":{{}}}},"b":{real}}}"#),
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("jobs.json"), &text).unwrap();
            assert!(set_aside(root.path()).unwrap().is_none(), "{text}");
            assert_eq!(
                std::fs::read_to_string(root.path().join("jobs.json")).unwrap(),
                text
            );
        }
        assert!(set_aside(tempfile::tempdir().unwrap().path())
            .unwrap()
            .is_none());
    }
}
