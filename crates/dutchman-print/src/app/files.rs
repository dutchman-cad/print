//! Private first-open files. Existing configuration is never replaced.
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

pub(super) const DEMO: &str = "[backend]\nkind = \"simulated\"\n\n[[printers]]\nid = \"try-it-out\"\nname = \"Try it out (simulated)\"\nmodel = \"Simulated printer\"\n";

/// The first config as Print wrote it, also after the update check was switched on its page.
pub(super) fn is_demo(text: &str) -> bool {
    text == DEMO
        || [true, false]
            .into_iter()
            .any(|on| with_update_checks(DEMO, on).is_ok_and(|demo| demo == text))
}

/// `text` with only `check_for_updates` set, comments and all other lines as they were.
/// The result is read back, so a layout this does not understand is an error.
pub(super) fn with_update_checks(text: &str, on: bool) -> Result<String, ()> {
    let mut wanted: toml::Table = toml::from_str(text).map_err(drop)?;
    wanted
        .entry("app")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or(())?
        .insert("check_for_updates".into(), on.into());
    let setting = format!("check_for_updates = {on}");
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let header = lines
        .iter()
        .position(|line| line.split('#').next().unwrap_or_default().trim() == "[app]");
    if let Some(header) = header {
        let old = lines
            .iter_mut()
            .skip(header.saturating_add(1))
            .take_while(|line| !line.trim_start().starts_with('['))
            .find(|line| line.trim_start().starts_with("check_for_updates"));
        if let Some(line) = old {
            let end = match (line.ends_with("\r\n"), line.ends_with('\n')) {
                (true, _) => "\r\n",
                (_, true) => "\n",
                _ => "",
            };
            let comment = line
                .split_once('#')
                .map(|(_, comment)| format!(" #{}", comment.trim_end()))
                .unwrap_or_default();
            *line = format!("{setting}{comment}{end}");
        } else if let Some(line) = lines.get_mut(header) {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            line.push_str(&setting);
            line.push('\n');
        }
    } else {
        if lines.last().is_some_and(|line| !line.ends_with('\n')) {
            lines.push("\n".into());
        }
        lines.push(format!("\n[app]\n{setting}\n"));
    }
    let changed = lines.concat();
    let read: toml::Table = toml::from_str(&changed).map_err(drop)?;
    if read == wanted {
        Ok(changed)
    } else {
        Err(())
    }
}

pub(super) fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|_| folder_error(path))?;
    dutchman_serve::prepare_data_dir(path).map_err(|_| folder_error(path))
}

pub(super) fn folder_error(path: &Path) -> String {
    format!("Cannot use {} as a private data folder. Check its permissions and free space, or choose --data-dir FOLDER.", path.display())
}

pub(super) fn new_file(path: &Path, text: &str) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

pub(super) fn config(path: &Path, create: bool) -> Result<crate::config::Config, String> {
    if create && !path.try_exists().map_err(|_| config_error(path))? {
        let parent = path.parent().ok_or_else(|| config_error(path))?;
        private_dir(parent)?;
        // Link a complete private file into place without replacing an existing config.
        let staged = parent.join(format!(".open-{}.toml", crate::new_job_id()?));
        new_file(&staged, DEMO).map_err(|_| config_error(path))?;
        let linked = std::fs::hard_link(&staged, path);
        let _ = std::fs::remove_file(&staged);
        match linked {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            // Some file systems have no links. This still never replaces an existing file.
            Err(_) => match new_file(path, DEMO) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(config_error(path))
                }
                _ => {}
            },
        }
    }
    crate::config::Config::load(path).map_err(|reason| {
        let reason = reason.trim_end();
        format!(
            "Cannot use the configuration in {}. {reason} Then open Dutchman Print again.",
            path.display()
        )
    })
}

/// The id that tells this data folder's app service from another person's.
pub(super) fn app_id(data: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut text = String::new();
    let file = std::fs::File::open(data.join("app.id")).ok()?;
    file.take(64).read_to_string(&mut text).ok()?;
    (text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(text)
}

/// Call with the startup lock held. A damaged id is replaced: it holds nothing of value.
pub(super) fn make_app_id(data: &Path) -> Result<String, String> {
    if let Some(id) = app_id(data) {
        return Ok(id);
    }
    let path = data.join("app.id");
    let _ = std::fs::remove_file(&path);
    let id = crate::new_job_id()?;
    new_file(&path, &id).map_err(|_| folder_error(data))?;
    Ok(id)
}

fn config_error(path: &Path) -> String {
    format!("Cannot read a valid configuration from {}. Check this file and its permissions, then open Dutchman Print again. Use dutchman-print config-check for details.", path.display())
}

pub fn data_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let path =
        std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("dutchman-print"));
    #[cfg(target_os = "macos")]
    let path = std::env::var_os("HOME")
        .map(|base| PathBuf::from(base).join("Library/Application Support/Dutchman Print"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|base| base.is_absolute())
        .map(|base| base.join("dutchman-print"))
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|base| PathBuf::from(base).join(".local/share/dutchman-print"))
        });
    path.filter(|path| path.is_absolute()).ok_or_else(||
        "Cannot find your data folder. Set DUTCHMAN_PRINT_DATA or --data-dir to a writable private folder.".into())
}

pub(super) fn lock(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(0);
    }
    // `serve` removes its lock on exit. If it unlinked this inode after our open,
    // lock the current file instead, just as the command line does.
    for _ in 0..10 {
        let file = options.open(path)?;
        file.try_lock().map_err(io::Error::other)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let held = file.metadata()?;
            let Ok(current) = std::fs::metadata(path) else {
                continue;
            };
            if held.ino() != current.ino() || held.dev() != current.dev() {
                continue;
            }
        }
        return Ok(file);
    }
    Err(io::Error::other(
        "The service lock changed. Open Dutchman Print again.",
    ))
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(super) fn error_page(folder: &Path, message: &str) -> Result<PathBuf, String> {
    private_dir(folder)?;
    let path = folder.join(format!("open-error-{}.html", crate::new_job_id()?));
    let html = format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; base-uri 'none'; form-action 'none'\"><title>Dutchman Print could not open</title><h1>Dutchman Print could not open</h1><p>{}</p><p>After fixing this, open Dutchman Print again.</p></html>", escape(message));
    new_file(&path, &html).map_err(|_| folder_error(folder))?;
    Ok(path)
}

#[cfg(test)]
mod update_setting_tests {
    use super::{is_demo, with_update_checks, DEMO};

    #[test]
    fn only_the_update_setting_changes() {
        for (before, after) in [
            ("a = 1", "a = 1\n\n[app]\ncheck_for_updates = false\n"),
            ("[app]", "[app]\ncheck_for_updates = false\n"),
            (
                "[app] # mine\r\n[b]\r\nc = 1\r\n",
                "[app] # mine\r\ncheck_for_updates = false\n[b]\r\nc = 1\r\n",
            ),
            (
                "# top\n[app]\n  check_for_updates = true # why\n[b]\ncheck_for_updates = true\n",
                "# top\n[app]\ncheck_for_updates = false # why\n[b]\ncheck_for_updates = true\n",
            ),
            (
                "[app]\ncheck_for_updates = false\n",
                "[app]\ncheck_for_updates = false\n",
            ),
        ] {
            assert_eq!(with_update_checks(before, false).as_deref(), Ok(after));
        }
        // Layouts this does not understand are left alone.
        for odd in [
            "app = { check_for_updates = true }",
            "app = 1",
            "not toml",
            "a = \"\"\"\n[app]\n\"\"\"\n",
        ] {
            assert_eq!(with_update_checks(odd, false), Err(()), "{odd}");
        }
    }
    #[test]
    fn the_first_config_is_known_after_the_box_was_used() {
        let off = with_update_checks(DEMO, false).unwrap();
        let on = with_update_checks(&off, true).unwrap();
        for text in [DEMO, &off, &on] {
            assert!(is_demo(text));
        }
        assert!(!is_demo(&format!("{DEMO}# mine\n")));
    }
}
