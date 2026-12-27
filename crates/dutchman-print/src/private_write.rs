//! Writes a private file so that stopping the program leaves no half-written copy of its
//! secrets behind. Only a file this run created is ever removed.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

struct State {
    /// Created by this run and not yet in place whole.
    unfinished: Option<PathBuf>,
    /// Put in place by this run.
    written: Option<PathBuf>,
}

/// Held while a file is created, renamed, or removed, so a stop sees each step done or not.
static STATE: Mutex<State> = Mutex::new(State {
    unfinished: None,
    written: None,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Create a private file relative to a pinned restore directory, without following links.
/// The caller owns the private staging tree and removes it on failure.
#[cfg(unix)]
pub(crate) fn create_at(parent: &std::fs::File, name: &str) -> io::Result<std::fs::File> {
    use rustix::fs::{openat, Mode, OFlags};
    watch();
    openat(
        parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map(std::fs::File::from)
    .map_err(io::Error::from)
}

/// A new private file, removed again when dropped unless kept or renamed.
pub(crate) struct Pending {
    path: PathBuf,
    done: bool,
}

impl Pending {
    /// Creates `path`, which must not exist, and writes `text` to it.
    pub(crate) fn create(path: &Path, text: &str) -> io::Result<Self> {
        watch();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut state = state();
        let mut file = options.open(path)?;
        state.unfinished = Some(path.to_owned());
        drop(state);
        let pending = Self {
            path: path.to_owned(),
            done: false,
        };
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        written.map(|()| pending)
    }

    #[cfg(unix)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Leaves the file where it was created.
    pub(crate) fn keep(mut self) {
        let mut state = state();
        state.unfinished = None;
        state.written = Some(self.path.clone());
        self.done = true;
    }

    /// Publishes a new target while keeping interruption reporting consistent.
    pub(crate) fn publish_new(
        mut self,
        target: &Path,
        publish: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut state = state();
        let result = publish(&self.path, target);
        if result.is_ok() {
            state.unfinished = None;
            state.written = Some(target.to_owned());
            self.done = true;
        }
        drop(state);
        result
    }

    /// Puts the file in place of `target`.
    pub(crate) fn rename(mut self, target: &Path) -> io::Result<()> {
        let mut state = state();
        let renamed = std::fs::rename(&self.path, target);
        if renamed.is_ok() {
            state.unfinished = None;
            state.written = Some(target.to_owned());
            self.done = true;
        }
        // Released first: dropping `self` after a failure takes the lock again.
        drop(state);
        renamed
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.done {
            let mut state = state();
            let _ = std::fs::remove_file(&self.path);
            state.unfinished = None;
        }
    }
}

/// Has Ctrl-C and the other stop signals end the program through `stop`.
fn watch() {
    // Without a listener a signal ends the program as usual, so the write goes ahead.
    #[cfg(unix)]
    let _ = crate::terminal_echo::listen();
    #[cfg(windows)]
    crate::console_echo::watch();
}

/// Ends the program after an interruption, saying whether a file was written.
#[cfg(any(unix, windows))]
pub(crate) fn stop(status: i32) -> ! {
    // Kept until exit, so nothing is created or renamed after the message.
    let mut state = state();
    let message = match (state.unfinished.take(), &state.written) {
        (Some(path), _) => match std::fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => format!(
                "Stopped. Cannot remove {}: {err}. It can hold secrets, so delete it.",
                path.display()
            ),
            _ => "Stopped. No file was written.".to_owned(),
        },
        (None, Some(path)) => format!("Stopped. {} was written.", path.display()),
        (None, None) => "Stopped. No file was written.".to_owned(),
    };
    // Not eprintln, which panics when the terminal has hung up.
    let _ = writeln!(io::stderr(), "\n{message}");
    std::process::exit(status);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use rustix::process::{getpid, kill_process, Signal};

    #[test]
    fn interrupted_write_child() {
        let Ok(case) = std::env::var("PRINT_WRITE_CASE") else {
            return;
        };
        let path = PathBuf::from(std::env::var_os("PRINT_WRITE_PATH").unwrap());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let created = Pending::create(&path, "synthetic-secret");
            let _held = match case.as_str() {
                "unfinished" => Some(created.unwrap()),
                "kept" => {
                    created.unwrap().keep();
                    None
                }
                "renamed" => {
                    let target = path.with_extension("toml");
                    created.unwrap().rename(&target).unwrap();
                    None
                }
                "not-ours" => {
                    assert!(created.is_err());
                    None
                }
                _ => panic!("unknown write case"),
            };
            kill_process(getpid(), Signal::INT).unwrap();
            // Only a bound: the listener ends the program long before this.
            std::thread::sleep(std::time::Duration::from_secs(30));
            panic!("the signal did not end the program");
        });
    }

    #[test]
    fn a_stop_removes_only_an_unfinished_file_and_says_what_was_written() {
        for case in ["unfinished", "kept", "renamed", "not-ours"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.init-1");
            if case == "not-ours" {
                std::fs::write(&path, "someone else's").unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "private_write::tests::interrupted_write_child",
                    "--nocapture",
                ])
                .env("PRINT_WRITE_CASE", case)
                .env("PRINT_WRITE_PATH", &path)
                .output()
                .unwrap();
            let shown = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(130), "{case}: {shown}");
            let target = path.with_extension("toml");
            let message = match case {
                "kept" => format!("Stopped. {} was written.", path.display()),
                "renamed" => format!("Stopped. {} was written.", target.display()),
                _ => "Stopped. No file was written.".to_owned(),
            };
            assert!(shown.contains(&message), "{case}: {shown}");
            assert_eq!(path.exists(), matches!(case, "kept" | "not-ours"), "{case}");
            assert_eq!(target.exists(), case == "renamed", "{case}");
        }
    }

    #[test]
    fn a_dropped_file_goes_and_a_file_already_there_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("staged");
        drop(Pending::create(&path, "synthetic-secret").unwrap());
        assert!(!path.exists());
        std::fs::write(&path, "someone else's").unwrap();
        assert!(Pending::create(&path, "synthetic-secret").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "someone else's");
    }
}
