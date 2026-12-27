use super::{
    Check,
    ResultKind::{Broken, Fine},
};
use std::{io::Read as _, path::Path};

pub(super) fn regular(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Refuse links, pipes and devices; use nonblocking open to cover replacement races.
pub(super) fn read(path: &Path, cap: u64) -> Result<String, ()> {
    if !regular(path) {
        return Err(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(
            rustix::fs::OFlags::NONBLOCK.bits() as i32 | rustix::fs::OFlags::NOFOLLOW.bits() as i32,
        );
    }
    let file = options.open(path).map_err(|_| ())?;
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.is_file() || metadata.len() > cap {
        return Err(());
    }
    let mut text = String::new();
    file.take(cap.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|_| ())?;
    if u64::try_from(text.len()).map_err(|_| ())? > cap {
        return Err(());
    }
    Ok(text)
}

pub(super) fn privacy(path: &Path, name: &str) -> Check {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        match std::fs::symlink_metadata(path) {
            Ok(m) if !m.file_type().is_symlink() && m.permissions().mode() & 0o077 == 0 => {
                Check::new(
                    name,
                    Fine,
                    "Group and other accounts have no file mode access.",
                    "No change needed.",
                )
            }
            Ok(_) => Check::new(
                name,
                Broken,
                "The file or folder is shared or is a symbolic link.",
                "Use a private file or folder with access limited to your account.",
            ),
            Err(_) => Check::new(
                name,
                Broken,
                "The file or folder is missing or inaccessible.",
                "Check the selected config and data folder paths.",
            ),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Check::unknown(
            name,
            "Checking account access on this system is not supported yet.",
            "Check the file or folder permissions in your system's security settings.",
        )
    }
}

pub(super) async fn check(path: &Path, data: &Path) -> Vec<Check> {
    // No service state lock, preparation directory creation, or lock file opens.
    let mut checks = vec![
        privacy(path, "config-file.privacy"),
        clock(std::time::SystemTime::now()),
    ];
    // Only a folder that isn't there; one that can't be read is still reported below.
    let new = std::fs::symlink_metadata(data)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if new {
        checks.push(Check::new(
            "data-folder",
            Fine,
            "The data folder does not exist yet; Print makes it when it is first needed.",
            "If you have printed before, check that --data-dir names the folder you used then.",
        ));
    } else {
        checks.extend([
            privacy(data, "data-folder.privacy"),
            writable(data),
            space(data),
        ]);
    }
    let zone_known = std::env::var("TZ").is_ok_and(|z| {
        matches!(z.as_str(), "UTC" | "GMT" | "UTC0" | "GMT0")
            || (!z.is_empty()
                && z.len() <= 256
                && !z.starts_with('/')
                && !z.contains('.')
                && z.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
                && Path::new("/usr/share/zoneinfo").join(z).is_file())
    }) || time::UtcOffset::current_local_offset().is_ok()
        || std::fs::read_link("/etc/localtime")
            .is_ok_and(|p| p.to_string_lossy().contains("zoneinfo/"));
    checks.push(if zone_known {
        Check::new(
            "computer.time-zone",
            Fine,
            "A local time zone is available.",
            "No change needed.",
        )
    } else {
        Check::unknown(
            "computer.time-zone",
            "The local time zone cannot be established.",
            "Set the operating system's time zone, then restart Print.",
        )
    });
    checks.push(Check::new(
        "computer.version",
        Fine,
        format!(
            "This command is Dutchman Print {}.",
            env!("CARGO_PKG_VERSION")
        ),
        "Include this version when reporting a problem.",
    ));
    if new {
        return checks;
    }
    checks.push(super::care::check(data));
    checks.extend(super::saved::check(data));
    let mut damaged = 0usize;
    let mut locks = Vec::new();
    let mut complete = false;
    if let Ok(entries) = std::fs::read_dir(data) {
        complete = true;
        for (i, entry) in entries.take(1025).enumerate() {
            if i == 1024 {
                complete = false;
                break;
            }
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.contains(".damaged") {
                damaged = damaged.saturating_add(1);
            }
            if name.ends_with(".lock") {
                locks.push(entry.path());
            }
        }
    }
    checks.push(if !complete {
        Check::unknown(
            "data-folder.damaged-files",
            "The bounded data folder scan could not finish.",
            "Check access to the data folder and inspect files put aside as damaged.",
        )
    } else {
        Check::new(
            "data-folder.damaged-files",
            if damaged == 0 { Fine } else { Broken },
            format!("{damaged} saved files were put aside as damaged."),
            if damaged == 0 {
                "No change needed."
            } else {
                "Keep those files for recovery; inspect the service log before preparing more jobs."
            },
        )
    });
    locks.sort();
    if locks.len() > 64 {
        checks.push(Check::unknown(
            "computer.locks",
            "Only the first 64 lock files can be inspected in one run.",
            "Inspect the remaining lock files locally without deleting them.",
        ));
    }
    for (i, lock) in locks.iter().take(64).enumerate() {
        checks.push(lock_check(lock, i + 1));
    }
    if locks.is_empty() {
        checks.push(if complete {
            Check::new(
                "computer.locks",
                Fine,
                "No command lock files were found.",
                "No change needed.",
            )
        } else {
            Check::unknown(
                "computer.locks",
                "Lock files could not be listed.",
                "Check access to the data folder.",
            )
        });
    }
    checks
}

fn writable(data: &Path) -> Check {
    if !std::fs::symlink_metadata(data).is_ok_and(|m| m.is_dir() && !m.permissions().readonly()) {
        return Check::new(
            "data-folder.writable",
            Broken,
            "The data folder is missing, read-only, or not a folder.",
            "Choose an existing private writable data folder with --data-dir.",
        );
    }
    #[cfg(unix)]
    {
        let writable = rustix::fs::access(data, rustix::fs::Access::WRITE_OK).is_ok();
        Check::new(
            "data-folder.writable",
            if writable { Fine } else { Broken },
            if writable {
                "The operating system permits writing to the data folder; no probe file was created."
            } else {
                "The operating system denies writing to the data folder."
            },
            if writable {
                "No change needed; a later write can still fail if storage changes."
            } else {
                "Choose a private folder your account can write to."
            },
        )
    }
    #[cfg(not(unix))]
    Check::unknown(
        "data-folder.writable",
        "The data folder is not marked read-only; a write was not attempted.",
        "Check that your account can create files there.",
    )
}

fn space(data: &Path) -> Check {
    #[cfg(unix)]
    if let Ok(stat) = rustix::fs::statvfs(data) {
        let bytes = u128::from(stat.f_bavail).saturating_mul(u128::from(stat.f_frsize));
        return Check::new(
            "data-folder.free-space",
            if bytes < 256 * 1024 * 1024 {
                Broken
            } else {
                Fine
            },
            format!(
                "{} MiB are available to this account.",
                bytes / (1024 * 1024)
            ),
            if bytes < 256 * 1024 * 1024 {
                "Free at least 256 MiB before preparing jobs; slicing may need more."
            } else {
                "Keep enough additional space for your models and slicer output."
            },
        );
    }
    let _ = data;
    Check::unknown(
        "data-folder.free-space",
        "Free space cannot be read on this folder or system.",
        "Check free space with the operating system's storage tools.",
    )
}

pub(super) fn clock(now: std::time::SystemTime) -> Check {
    let plausible = now
        .duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|d| (1_704_067_200..4_102_444_800).contains(&d.as_secs()));
    Check::new(
        "computer.clock",
        if plausible { Fine } else { Broken },
        if plausible {
            "The clock is between 2024 and 2100; this is a plausibility check."
        } else {
            "The clock is outside the plausible range of 2024 through 2099."
        },
        if plausible {
            "Keep automatic time synchronization enabled."
        } else {
            "Correct the computer's date and time before connecting over TLS."
        },
    )
}

fn lock_check(path: &Path, number: usize) -> Check {
    let name = format!("lock-{number}");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let (Ok(metadata), Ok(table)) = (
            std::fs::metadata(path),
            read(Path::new("/proc/locks"), 1024 * 1024),
        ) {
            let dev = metadata.dev();
            let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xfffff000);
            let minor = (dev & 0xff) | ((dev >> 12) & 0xffffff00);
            let identity = format!("{major:02x}:{minor:02x}:{}", metadata.ino());
            for line in table.lines().take(8192) {
                let words: Vec<_> = line.split_whitespace().take(12).collect();
                if words.get(5).is_some_and(|word| *word == identity) {
                    let pid = words.get(4).and_then(|w| w.parse::<u32>().ok());
                    let command =
                        pid.and_then(|p| read(Path::new(&format!("/proc/{p}/comm")), 256).ok());
                    let ours = command
                        .as_deref()
                        .is_some_and(|c| c.trim() == "dutchman-print");
                    let owner = if ours {
                        let args = pid.and_then(|p| {
                            read(Path::new(&format!("/proc/{p}/cmdline")), 65536).ok()
                        });
                        args.as_deref().and_then(command_name).map_or_else(
                            || "Dutchman Print holds this lock.".to_owned(),
                            |command| {
                                format!("The Dutchman Print {command} command holds this lock.")
                            },
                        )
                    } else {
                        "Another command holds this lock; its identity is unavailable.".to_owned()
                    };
                    // Print holds its own locks while it works, so that alone is nothing to look at.
                    return Check::new(name, if ours { Fine } else { super::ResultKind::LookAtThis }, owner,
                        "Do not delete a held lock; let that command finish, and keep the service available for Stop and Cancel.");
                }
            }
            return Check::new(
                name,
                Fine,
                "No holder was visible for this lock file at the time of the check.",
                "Leave lock files in place; a file alone does not mean a command is running.",
            );
        }
    }
    let _ = path;
    Check::unknown(
        name,
        "Reading lock ownership is not supported yet on this system or process namespace.",
        "Look for Dutchman Print commands in the system process viewer; do not delete lock files.",
    )
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn command_name(args: &str) -> Option<&'static str> {
    let mut words = args.split('\0').skip(1).take(256);
    while let Some(word) = words.next() {
        if matches!(word, "--config" | "--data-dir") {
            let _ = words.next();
            continue;
        }
        if word.starts_with('-') {
            continue;
        }
        return [
            "serve", "print", "printers", "status", "stop", "cancel", "pause", "resume", "clear",
            "history", "queue", "jobs", "doctor", "check", "inspect", "watch", "care",
        ]
        .into_iter()
        .find(|command| *command == word);
    }
    None
}
