//! Starting a PrusaSlicer or OrcaSlicer that was installed as a Flatpak.
//!
//! Its launcher script cannot be used as it is, as tried with 2.9.8: the slicer sees only the
//! home folder and removable media, so not Print's default data folder, and the launcher exits
//! with 0 even when slicing failed. So Print starts the same app through `flatpak run`, shares
//! only the folders of this job with it, and runs the slicer program itself. OrcaSlicer 2.3.0 sees
//! the same folders.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Each app, and the slicer program in it. Without one, the app's own start command is used.
const APPS: &[(&str, Option<&str>)] = &[
    ("com.prusa3d.PrusaSlicer", Some("prusa-slicer")),
    ("io.github.softfever.OrcaSlicer", Some("orca-slicer")),
    // Not tried yet, so nothing is assumed about its programs.
    ("com.orcaslicer.OrcaSlicer", None),
];

/// The installation a launcher belongs to. Nothing for one that the computer's owner added
/// elsewhere, such as in `/opt`: its launcher knows where it is, and Flatpak needs its name.
fn installation(launcher: &Path) -> Option<&'static str> {
    let folder = launcher.parent()?;
    if folder == Path::new("/var/lib/flatpak/exports/bin") {
        Some("--system")
    } else if folder.ends_with(".local/share/flatpak/exports/bin") {
        Some("--user")
    } else {
        None
    }
}

/// The arguments that come before the slicer's own. Nothing for another program, or for a folder
/// that `--filesystem` could read as something else.
fn arguments(launcher: &Path, folders: &[&Path]) -> Option<Vec<OsString>> {
    let (app, program) = APPS
        .iter()
        .find(|(app, _)| launcher.file_name().is_some_and(|name| name == *app))?;
    let mut arguments: Vec<OsString> = vec!["run".into(), installation(launcher)?.into()];
    arguments.extend(program.map(|program| format!("--command={program}").into()));
    for folder in folders {
        let text = folder.to_str()?;
        if !folder.is_absolute() || text.contains('\\') {
            return None;
        }
        // An unescaped colon starts a permission, such as `:ro`.
        arguments.push(format!("--filesystem={}", text.replace(':', "\\:")).into());
    }
    arguments.push((*app).into());
    Some(arguments)
}

fn program(paths: Option<OsString>) -> Option<PathBuf> {
    std::env::split_paths(&paths?)
        .map(|folder| folder.join("flatpak"))
        .find(|path| path.is_absolute() && super::is_executable(path))
}

/// The command that starts this slicer, without the slicer's own arguments.
pub(super) fn command(executable: &Path, folders: &[&Path]) -> tokio::process::Command {
    if let Some(arguments) = arguments(executable, folders) {
        if let Some(program) = program(std::env::var_os("PATH")) {
            let mut command = tokio::process::Command::new(program);
            command.args(arguments);
            return command;
        }
    }
    tokio::process::Command::new(executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_flatpak_launcher_is_started_with_the_job_folders_shared() {
        let folders = [Path::new("/tmp/print/job 1"), Path::new("/data/a:ro")];
        for (launcher, installation) in [
            (
                "/var/lib/flatpak/exports/bin/com.prusa3d.PrusaSlicer",
                "--system",
            ),
            (
                "/home/example/.local/share/flatpak/exports/bin/com.prusa3d.PrusaSlicer",
                "--user",
            ),
        ] {
            let expected: Vec<OsString> = [
                "run",
                installation,
                "--command=prusa-slicer",
                "--filesystem=/tmp/print/job 1",
                "--filesystem=/data/a\\:ro",
                "com.prusa3d.PrusaSlicer",
            ]
            .into_iter()
            .map(OsString::from)
            .collect();
            assert_eq!(arguments(Path::new(launcher), &folders), Some(expected));
        }
    }

    #[cfg(unix)]
    #[test]
    fn both_orcaslicer_apps_are_started_with_the_job_folder_shared() {
        for (app, program) in [
            (
                "io.github.softfever.OrcaSlicer",
                Some("--command=orca-slicer"),
            ),
            ("com.orcaslicer.OrcaSlicer", None),
        ] {
            let launcher = Path::new("/var/lib/flatpak/exports/bin").join(app);
            let expected: Vec<OsString> = ["run", "--system"]
                .into_iter()
                .chain(program)
                .chain(["--filesystem=/tmp/job", app])
                .map(OsString::from)
                .collect();
            assert_eq!(
                arguments(&launcher, &[Path::new("/tmp/job")]),
                Some(expected)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn other_programs_and_unclear_folders_are_started_as_they_are() {
        let launcher = Path::new("/var/lib/flatpak/exports/bin/com.prusa3d.PrusaSlicer");
        for folder in ["/data/a\\b", "relative"] {
            assert_eq!(arguments(launcher, &[Path::new(folder)]), None, "{folder}");
        }
        for program in [
            "/usr/bin/prusa-slicer",
            "/home/example/bin/com.prusa3d.PrusaSlicer",
            "/var/lib/flatpak/exports/bin/org.example.Other",
            "/opt/flatpak/exports/bin/com.prusa3d.PrusaSlicer",
        ] {
            assert_eq!(arguments(Path::new(program), &[]), None, "{program}");
        }
        assert_eq!(program(None), None);
    }
}
