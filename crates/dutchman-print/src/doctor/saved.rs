//! Inspect optional stores without recovery, locks, connections, or private output.
use super::{computer, Check, ResultKind};
use std::path::Path;

fn inspect(
    root: &Path,
    file: &str,
    label: &str,
    cap: u64,
    valid: impl FnOnce(&[u8]) -> bool,
) -> Check {
    let path = root.join(file);
    let absent =
        std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let good = absent || computer::read(&path, cap).is_ok_and(|text| valid(text.as_bytes()));
    Check::new(
        label,
        if good {
            ResultKind::Fine
        } else {
            ResultKind::Broken
        },
        if absent {
            "This optional data file has no saved data yet."
        } else if good {
            "The optional data file is readable and valid."
        } else {
            "An optional data file is damaged, too large, or cannot be read."
        },
        if good {
            "No change needed."
        } else {
            "Keep a private backup and review the service log and data folder; Stop and Cancel remain available."
        },
    )
}

pub(super) fn check(root: &Path) -> Vec<Check> {
    let mut checks = vec![
        inspect(
            root,
            "kept-files/index.json",
            "data-folder.kept-files",
            16 << 20,
            crate::kept_files::valid_saved,
        ),
        inspect(
            root,
            "statistics.json",
            "data-folder.statistics",
            16 << 20,
            crate::statistics::valid_saved,
        ),
        inspect(
            root,
            "spools.json",
            "data-folder.spools",
            4 << 20,
            crate::spools::valid_saved,
        ),
        inspect(
            root,
            "mqtt-discovery.json",
            "data-folder.mqtt-discovery",
            1 << 20,
            crate::mqtt_status::valid_saved,
        ),
    ];
    if root
        .join("statistics-recovery.json")
        .symlink_metadata()
        .is_ok()
    {
        checks.push(Check::unknown(
            "data-folder.statistics-recovery",
            "Statistics has a recovery marker; older totals may be incomplete.",
            "Keep a private backup and review stats and the service log before relying on lifetime totals.",
        ));
    }
    // A hash names each destination's files; never copy it or any stored text into a report.
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.take(1024).flatten() {
            let file = entry.file_name();
            let Some(file) = file.to_str() else { continue };
            if file
                .strip_prefix("cost-")
                .and_then(|tail| tail.strip_suffix(".json"))
                .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                checks.push(inspect(
                    root,
                    file,
                    &format!("data-folder.cost-{}", checks.len()),
                    64 << 10,
                    crate::cost_history::valid_saved,
                ));
                continue;
            }
            let Some(tail) = file.strip_prefix("messages-") else {
                continue;
            };
            let Some((hash, suffix)) = tail.split_once(".json") else {
                continue;
            };
            if hash.len() != 64
                || !hash.bytes().all(|c| c.is_ascii_hexdigit())
                || !matches!(suffix, "" | ".rate" | ".result")
            {
                continue;
            }
            let cap = match suffix {
                ".rate" => 4096,
                ".result" => 6,
                _ => 1 << 20,
            };
            checks.push(inspect(
                root,
                file,
                &format!("data-folder.messages-{}", checks.len()),
                cap,
                |bytes| crate::messages::valid_saved(bytes, suffix),
            ));
        }
    }
    checks
}
