//! Sets the demo's finished jobs aside when a real printer takes its place.
//!
//! Real printers cannot load simulated jobs. The files are moved, never deleted, and only while
//! this process holds the service lock and no service is running. The same happens the other way
//! round, when the last real printer is removed and the simulated one comes back.
use std::io::Read as _;
use std::path::{Path, PathBuf};

const MAX_STATE: u64 = 16 << 20;
const MAX_HISTORY: u64 = 32 << 20;
const HISTORY: [&str; 2] = ["history-pending.json", "history.jsonl"];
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
            return Err("Some finished jobs could not be put back. They are in a simulated-jobs or printer-jobs folder in the data folder.".into());
        }
        Ok(())
    }
}

/// True only when every saved job was written by the simulated backend. Anything unclear is
/// left where it is, so a real printer's jobs are never moved.
fn all_simulated(data: &Path) -> bool {
    let Some(bytes) = read(&data.join("jobs.json"), MAX_STATE) else {
        return false;
    };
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

/// The whole file, or `None` when it is missing, unreadable, or larger than `limit`.
fn read(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// History outlives its jobs, so it can hold a real printer's prints beside simulated jobs. It
/// moves only when every record in it is simulated. Real services read either kind.
fn history_simulated(data: &Path) -> bool {
    let path = data.join("history.jsonl");
    if path
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return true;
    }
    read(&path, MAX_HISTORY).is_some_and(|bytes| {
        bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .all(|line| {
                serde_json::from_slice::<serde_json::Value>(line).is_ok_and(|record| {
                    record.get("printer_kind").and_then(|kind| kind.as_str()) == Some("simulated")
                })
            })
    })
}

/// True only when every saved job is a real printer's and has ended. One that may still be
/// running is never put away, so the simulated printer cannot start over it.
fn all_real_and_ended(data: &Path) -> bool {
    let Some(bytes) = read(&data.join("jobs.json"), MAX_STATE) else {
        return false;
    };
    let Ok(jobs) =
        serde_json::from_slice::<std::collections::BTreeMap<String, serde_json::Value>>(&bytes)
    else {
        return false;
    };
    !jobs.is_empty()
        && jobs.values().all(|job| {
            let state = job.pointer("/job/state").and_then(|state| state.as_str());
            job.get("digest").is_some()
                && job.get("elapsed").is_none()
                && matches!(state, Some("done" | "ended" | "cancelled" | "failed"))
        })
}

/// Moves the demo's jobs into a folder of their own. `None` when there are none.
pub(super) fn set_aside(data: &Path) -> Result<Option<Aside>, String> {
    if !all_simulated(data) {
        return Ok(None);
    }
    let history = history_simulated(data);
    let files = FILES
        .iter()
        .filter(|name| history || !HISTORY.contains(name))
        .copied();
    move_aside(data, "simulated-jobs", files).map(Some)
}

/// Moves the ended jobs of removed real printers, which the simulated printer cannot load.
/// History and the bed checks stay. `None` when there are none.
pub(super) fn set_real_aside(data: &Path) -> Result<Option<Aside>, String> {
    if !all_real_and_ended(data) {
        return Ok(None);
    }
    move_aside(
        data,
        "printer-jobs",
        ["saved.json", "queue.json", "jobs.json"].into_iter(),
    )
    .map(Some)
}

fn move_aside(
    data: &Path,
    kind: &str,
    files: impl Iterator<Item = &'static str>,
) -> Result<Aside, String> {
    let failed = || {
        format!("Cannot set the finished jobs in {} aside. Check the folder's permissions and free space, then try again.", data.display())
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let folder = (0..100)
        .map(|count| data.join(format!("{kind}-{stamp}-{count}")))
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
    names.extend(files.map(Into::into));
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
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMULATED: &str = r#"{"a":{"job":{},"created":{},"elapsed":{},"since":null}}"#;
    const RECORD: &str = "{\"printer\":\"try-it-out\",\"printer_kind\":\"simulated\"}\n";

    #[test]
    fn simulated_jobs_move_whole_and_can_come_back() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let job = data.join("a".repeat(32));
        std::fs::create_dir(&job).unwrap();
        std::fs::write(job.join(crate::server::job_folders::MARKER), "").unwrap();
        let other = data.join("b".repeat(32));
        std::fs::create_dir(&other).unwrap();
        for name in ["saved.json", "confirmations.json"] {
            std::fs::write(data.join(name), name).unwrap();
        }
        std::fs::write(data.join("history.jsonl"), RECORD).unwrap();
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
    fn a_removed_printers_ended_jobs_move_and_its_history_stays() {
        for (state, moves) in [
            ("done", true),
            ("ended", true),
            ("ready", false),
            ("printing", false),
            ("surprise", false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            let jobs = format!(r#"{{"a":{{"job":{{"state":"{state}"}},"digest":"d"}}}}"#);
            std::fs::write(data.join("jobs.json"), &jobs).unwrap();
            for name in ["saved.json", "history.jsonl", "safety.json"] {
                std::fs::write(data.join(name), name).unwrap();
            }
            let aside = set_real_aside(data).unwrap();
            assert_eq!(aside.is_some(), moves, "{state}");
            assert_eq!(data.join("jobs.json").exists(), !moves, "{state}");
            assert_eq!(data.join("saved.json").exists(), !moves, "{state}");
            assert!(data.join("history.jsonl").exists() && data.join("safety.json").exists());
            if let Some(aside) = aside {
                aside.put_back().unwrap();
            }
            assert_eq!(
                std::fs::read_to_string(data.join("jobs.json")).unwrap(),
                jobs
            );
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("jobs.json"), SIMULATED).unwrap();
        assert!(set_real_aside(root.path()).unwrap().is_none());
    }

    #[test]
    fn history_with_a_real_printers_prints_stays() {
        let real = RECORD.replace("simulated", "octoprint");
        for history in [format!("{RECORD}{real}"), real, format!("{RECORD}{{")] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            std::fs::write(data.join("jobs.json"), SIMULATED).unwrap();
            std::fs::write(data.join("history.jsonl"), &history).unwrap();
            std::fs::write(data.join("history-pending.json"), "{}").unwrap();
            assert!(set_aside(data).unwrap().is_some());
            assert!(!data.join("jobs.json").exists());
            assert!(data.join("history-pending.json").exists());
            assert_eq!(
                std::fs::read_to_string(data.join("history.jsonl")).unwrap(),
                history
            );
        }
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
