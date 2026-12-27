use super::{
    Check,
    ResultKind::{Broken, Fine, LookAtThis},
};
use crate::{
    config::Config,
    slicer::{presence, OutputKind, Slicer},
};
use futures_util::{stream, StreamExt as _};
use std::{
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) async fn check(config: Option<&Config>, data: &Path, slice: bool) -> Vec<Check> {
    let Some(config) = config else {
        return vec![Check::unknown(
            "slicers",
            "Slicer checks need a valid config.",
            "Fix config-file first, then run doctor again.",
        )];
    };
    let slicers: Vec<_> = config
        .slicer
        .iter()
        .map(|s| (None, s))
        .chain(config.slicers.iter().map(|(name, s)| (Some(name), s)))
        .collect();
    let jobs: Vec<_> = config
        .printers
        .iter()
        .filter(|p| {
            !config.sliced_only(p)
                && if config.backend.kind == "simulated" {
                    config.backend.slice
                } else {
                    !crate::config::sliceless(p)
                }
        })
        .filter_map(|p| config.slicer_for(p).ok().map(|s| (p, s)))
        .collect();
    let sliced_only: Vec<_> = config
        .printers
        .iter()
        .filter(|p| config.sliced_only(p))
        .collect();
    // Use exactly the same lookup rules and caps as config-check --slicer. Private values
    // never become output: even messages and preset names are reduced to fixed categories.
    let items = presence::check(&slicers, Some(&jobs), &sliced_only, &|_| "subject".into());
    let mut checks: Vec<_> = items.iter().enumerate().map(|(i, item)| {
        let result = match item.result {
            presence::Outcome::Found | presence::Outcome::NotNeeded => Fine,
            presence::Outcome::Missing | presence::Outcome::Refused => Broken,
            _ => LookAtThis,
        };
        Check::new(format!("slicer-item-{}", i + 1), result,
            match item.result {
                presence::Outcome::Found => "The program, preset or Cura file was found.",
                presence::Outcome::NotNeeded => "This printer uses already sliced files and needs no slicer.",
                presence::Outcome::Missing => "A required slicer program, preset or Cura file is missing.",
                presence::Outcome::Refused => "A slicer preset or Cura file is present but cannot be used.",
                presence::Outcome::Note => "An unused slicer has a missing or unusable file.",
                presence::Outcome::CannotTell => "A preset or Cura file could not be checked.",
            }, if result == Fine { "No change needed." } else { "Run config-check --slicer for the setting; install the program or save the named presets in its application." })
    }).collect();
    let fleet = config;
    let versions = stream::iter(slicers.iter().enumerate()).map(|(i, (_, config))| async move {
        let name = format!("slicer-{}.version", i + 1);
        let (executable, _) = crate::slicer::locate(config);
        let Some(executable) = executable else { return (i, Check::new(name, Broken, "The slicer executable was not found.", "Install the slicer or set its path in config.")); };
        let args = if config.kind == "cura" { vec!["help"] } else { vec!["--version"] };
        let output = super::process::run(&executable, &args).await;
        (i, match output {
            Ok(text) => {
                match version(&text, &config.kind, fleet) {
                    Some(version) => Check::new(name, Fine, format!("Slicer version {version} answered within three seconds."), "No change needed."),
                    None => Check::unknown(name, "The slicer started but a private-safe version number could not be extracted.", "Read the exact version in the slicer's application; raw diagnostic output is withheld."),
                }
            }
            Err(()) => Check::new(name, Broken, "The slicer's version or help command failed, exceeded its output cap, or took over three seconds.", "Open the slicer yourself; check its installation, executable permission and configured path."),
        })
    }).buffer_unordered(4).collect::<Vec<_>>().await;
    let mut versions = versions;
    versions.sort_by_key(|(i, _)| *i);
    checks.extend(versions.into_iter().map(|(_, c)| c));
    if !slice {
        checks.push(Check::new("slicers.cube", Fine, "Slicing was not tried.", "Run doctor --slice to test each printer's presets without uploading or starting anything."));
    } else {
        let results = stream::iter(jobs.iter()).map(|(printer, slicer)| async move {
            let number = config.printers.iter().position(|p| std::ptr::eq(p, *printer)).map_or(0, |i| i + 1);
            let result = cube(slicer, printer, data).await;
            (number, Check::new(format!("printer-{number}.cube"), if result.is_ok() { Fine } else { Broken },
                if result.is_ok() { "The built-in cube sliced locally within one minute." } else { "The built-in cube could not be sliced within one minute." },
                if result.is_ok() { "No change needed; no output was uploaded or started." } else { "Check data folder access, free space and presets; open the slicer to inspect its setup." }))
        }).buffer_unordered(2).collect::<Vec<_>>().await;
        let mut results = results;
        results.sort_by_key(|(i, _)| *i);
        checks.extend(results.into_iter().map(|(_, c)| c));
        if jobs.is_empty() {
            checks.push(Check::new(
                "slicers.cube",
                Fine,
                "No configured printer needs local slicing.",
                "No change needed.",
            ));
        }
    }
    checks
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn private_folder() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
}
async fn cube(
    slicer: &crate::slicer::Config,
    printer: &crate::config::Printer,
    data: &Path,
) -> Result<(), ()> {
    // Before the first print there is no data folder yet; slicing is asked for, so make it.
    if !data.exists() {
        let _ = private_folder().recursive(true).create(data);
    }
    if super::computer::privacy(data, "data").result == Broken {
        return Err(());
    }
    let folder = data.join(format!("doctor-{}", crate::new_job_id().map_err(|_| ())?));
    private_folder().create(&folder).map_err(|_| ())?;
    let scratch = Scratch(folder);
    let input = scratch.0.join("cube.stl");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(&input)
        .and_then(|mut f| f.write_all(&cube_bytes()))
        .map_err(|_| ())?;
    let mut config = slicer.clone();
    config.timeout_seconds = 60;
    let slicer = Slicer::new(config).map_err(|_| ())?;
    // Test the same output kind real preparation uses; no backend prepare or upload call.
    let kind = if printer.kind.as_deref() == Some("bambu") {
        OutputKind::ThreeMf
    } else {
        OutputKind::Gcode
    };
    tokio::time::timeout(
        Duration::from_secs(60),
        slicer.prepare(&input, printer, &crate::backend::Options::default(), kind),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;
    Ok(())
}

pub(super) fn cube_bytes() -> Vec<u8> {
    let (a, b, c, d, e, f, g, h) = (
        [0f32, 0., 0.],
        [5., 0., 0.],
        [5., 5., 0.],
        [0., 5., 0.],
        [0., 0., 5.],
        [5., 0., 5.],
        [5., 5., 5.],
        [0., 5., 5.],
    );
    let triangles = [
        [a, c, b],
        [a, d, c],
        [e, f, g],
        [e, g, h],
        [a, b, f],
        [a, f, e],
        [b, c, g],
        [b, g, f],
        [c, d, h],
        [c, h, g],
        [d, a, e],
        [d, e, h],
    ];
    let mut bytes = vec![0; 80];
    bytes.extend(12u32.to_le_bytes());
    for triangle in triangles {
        for coordinate in [0f32; 3] {
            bytes.extend(coordinate.to_le_bytes());
        }
        for vertex in triangle {
            for coordinate in vertex {
                bytes.extend(coordinate.to_le_bytes());
            }
        }
        bytes.extend([0, 0]);
    }
    bytes
}

/// Only a short dotted version immediately after a known product name is allowed.
/// In particular, arbitrary log lines, host addresses and wrapper output are not exported.
pub(super) fn version(text: &str, kind: &str, config: &Config) -> Option<String> {
    // A wrapper could print the contents of a credential file. Do not open secrets
    // for diagnosis; withhold its version instead when those contents are unknown.
    if config
        .mqtt
        .as_ref()
        .is_some_and(|m| m.password_file.is_some())
        || config
            .messages
            .iter()
            .any(|m| m.token_file.is_some() || m.address_file.is_some())
    {
        return None;
    }
    let prefixes: &[&str] = match kind {
        "prusaslicer" => &["PrusaSlicer "],
        "orcaslicer" => &["OrcaSlicer "],
        "cura" => &["CuraEngine ", "Cura_SteamEngine version "],
        _ => return None,
    };
    let number = text.lines().take(256).find_map(|line| {
        prefixes
            .iter()
            .find_map(|prefix| line.trim().strip_prefix(*prefix))
            .and_then(|tail| tail.split_whitespace().next())
            .filter(|number| {
                let parts: Vec<_> = number.split('.').take(5).collect();
                (2..=3).contains(&parts.len())
                    && parts.iter().all(|part| {
                        !part.is_empty()
                            && part.len() <= 3
                            && part.bytes().all(|b| b.is_ascii_digit())
                    })
            })
    })?;
    let mut private = config.private_values();
    for p in &config.printers {
        private.extend(
            [
                Some(&p.id),
                Some(&p.name),
                Some(&p.model),
                p.username.as_ref(),
                p.slug.as_ref(),
                p.printer_profile.as_ref(),
                p.print_profile.as_ref(),
                p.filament_profile.as_ref(),
                p.external_job.as_ref(),
            ]
            .into_iter()
            .flatten()
            .cloned(),
        );
    }
    for s in config.slicer.iter().chain(config.slicers.values()) {
        for path in s
            .path
            .iter()
            .chain(s.datadir.iter())
            .chain(s.definition.iter())
            .chain(s.settings.iter())
        {
            private.extend(
                path.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned()),
            );
        }
    }
    for key in ["USER", "USERNAME", "LOGNAME", "HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(key) {
            private.extend(
                Path::new(&value)
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned()),
            );
        }
    }
    if private.iter().any(|secret| {
        !secret.is_empty() && (number.contains(secret.as_str()) || secret.contains(number))
    }) {
        return None;
    }
    Some(number.to_owned())
}
