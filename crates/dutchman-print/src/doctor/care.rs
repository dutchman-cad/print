//! Read-only care diagnosis: no care/history locks, recovery, or machine connections.
use super::{computer, Check, ResultKind};
use std::path::Path;

pub(super) fn check(root: &Path) -> Check {
    let path = root.join("care.json");
    if std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Check::new(
            "data-folder.care",
            ResultKind::Fine,
            "Printer care has no saved data yet.",
            "Use care add when you want to track a task.",
        );
    }
    let valid = computer::read(&path, crate::care::MAX_BYTES)
        .is_ok_and(|text| crate::care::valid_saved(text.as_bytes()));
    Check::new(
        "data-folder.care",
        if valid {
            ResultKind::Fine
        } else {
            ResultKind::Broken
        },
        if valid {
            "The care.json file is readable and valid."
        } else {
            "The care.json file is damaged, too large, or cannot be read."
        },
        if valid {
            "No change needed; care reminders are advisory."
        } else {
            "Keep a private backup and review care list and the service log; Stop and Cancel remain available."
        },
    )
}
