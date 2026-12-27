//! Inspect access credential files without hashing, changing, or reporting their contents.
use super::{computer, Check, ResultKind};
use std::path::Path;

pub(super) fn check(config: Option<&crate::config::Config>, path: &Path) -> Vec<Check> {
    let Some(config) = config else {
        return Vec::new();
    };
    config.access.iter().enumerate().filter_map(|(n, entry)| {
        let file = entry.password_file.as_ref()?;
        let file = path.parent().unwrap_or(Path::new(".")).join(file);
        let good = computer::privacy(&file, "access-password").result != ResultKind::Broken
            && computer::read(&file, 1026).is_ok_and(|text| {
                let text = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(&text);
                !text.is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control)
            });
        Some(Check::new(format!("access-password-{}", n + 1), if good { ResultKind::Fine } else { ResultKind::Broken },
            if good { "The access password file is readable and private." } else { "An access password file is damaged, missing, or not private." },
            if good { "No change needed." } else { "Correct the private password file before restarting; keep the running service available for Stop and Cancel." }))
    }).collect()
}
