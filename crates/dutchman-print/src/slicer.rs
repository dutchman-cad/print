//! External slicer commands. Presets belong to the installed slicer.

pub(crate) mod brim;
pub(crate) mod cura;
mod failure;
mod flatpak;
mod orca;
#[doc(hidden)]
pub mod output;
mod pair;
mod parents;
#[path = "results/pieces.rs"]
mod result_piece_count;
pub(crate) use result_piece_count::read as result_pieces;
mod parts;
pub(crate) mod placement;
mod plates;
pub(crate) mod presence;
mod printer_model;
pub mod profiles;
mod vendor;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt as _};

use crate::backend::{Estimate, Options};
use crate::upload::ModelKind;

/// Refused wherever a preset name meets Cura: at load, for a job, and before slicing.
pub(crate) const CURA_NAMES: &str = "Cura profile names are not supported yet. Remove printer, print and filament profile names and use slicer.definition and slicer.settings.";

// process_group(0) makes the child's PID its group ID. Keep this independent
// of Child::id(), which becomes None after wait reaps a wrapper that exited.
#[cfg(unix)]
pub(crate) struct SlicerGroup(Option<rustix::process::Pid>);

#[cfg(unix)]
impl SlicerGroup {
    pub(crate) fn new(child: &tokio::process::Child) -> Self {
        Self(child.id().filter(|id| *id > 1).and_then(|id| {
            i32::try_from(id)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
        }))
    }

    /// Leaves the group alone: its leader finished, so its ID may be used again.
    pub(crate) fn release(&mut self) {
        self.0 = None;
    }

    pub(crate) fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(unix)]
impl Drop for SlicerGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub kind: String,
    pub path: Option<PathBuf>,
    pub datadir: Option<PathBuf>,
    pub definition: Option<PathBuf>,
    #[serde(default)]
    pub settings: Vec<PathBuf>,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}

fn default_timeout() -> u64 {
    600
}

impl Config {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !matches!(self.kind.as_str(), "prusaslicer" | "orcaslicer" | "cura") {
            return Err(format!(
                "Slicer kind \"{}\" is not supported yet. Use prusaslicer, orcaslicer or cura.",
                crate::terminal_line(&self.kind)
            ));
        }
        if self.kind == "cura" {
            if self.datadir.is_some() {
                return Err(
                    "Cura does not use slicer.datadir. Set slicer.definition and slicer.settings."
                        .into(),
                );
            }
            if self.definition.is_none() {
                return Err("Set slicer.definition to a CuraEngine definition JSON file.".into());
            }
            if self.settings.len() > 32 {
                return Err("Use at most 32 Cura settings files.".into());
            }
            for path in self.definition.iter().chain(&self.settings) {
                if path.as_os_str().is_empty() || !path.is_file() {
                    return Err("Cannot locate Cura definition or settings file. Set slicer.definition and slicer.settings to existing files.".into());
                }
            }
        } else if self.definition.is_some() || !self.settings.is_empty() {
            return Err("Use slicer.definition and slicer.settings only with kind cura.".into());
        }
        if self.timeout_seconds == 0 || self.timeout_seconds > 86400 {
            return Err("Set slicer.timeout_seconds between 1 and 86400.".into());
        }
        Ok(())
    }

    /// Refuses an STL when a setting only a 3MF project could supply has no preset. Cura
    /// takes every setting from its definition and settings files, which are always set.
    pub(crate) fn check_stl(
        &self,
        printer: &crate::config::Printer,
        options: &Options,
    ) -> Result<(), String> {
        if self.kind == "cura" {
            return Ok(());
        }
        let missing: Vec<_> = ["printer_profile", "print_profile", "filament_profile"]
            .into_iter()
            .zip(profiles(printer, options))
            .filter_map(|(name, profile)| profile.is_none().then_some(name))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!(
            "An STL has no print settings, and this printer has no {}. Set it in the configuration or for this job, or choose a .3mf file.",
            missing.join(", ")
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Gcode,
    ThreeMf,
}

pub struct Prepared {
    pub path: PathBuf,
    pub estimate: Estimate,
    /// The plate of a 3MF that was read, which is the plate to start.
    pub plate: u32,
}

pub struct Slicer {
    config: Config,
    executable: PathBuf,
}

/// The advice inside a slicer error, which has no profile name and no path. A real printer's
/// refusal shows only this part of the error.
pub(crate) fn advice_in(error: &str) -> Option<&'static str> {
    orca::public(error).or_else(|| failure::public(error))
}

impl Slicer {
    pub(crate) fn statistics_kind(&self) -> String {
        self.config.kind.clone()
    }
    pub fn new(config: Config) -> Result<Self, String> {
        config.validate()?;
        let executable = executable(&config)?;
        Ok(Self { config, executable })
    }

    pub(crate) fn plate_config(&self) -> Config {
        self.config.clone()
    }

    /// What tells this setup apart when it has no preset names.
    pub(crate) fn setup(&self) -> Option<String> {
        cura::setup(&self.config)
    }
    pub(crate) fn check_stl(
        &self,
        printer: &crate::config::Printer,
        options: &Options,
    ) -> Result<(), String> {
        self.config.check_stl(printer, options)
    }

    /// Runs in the input's private job folder. The caller chooses the printer's file kind.
    pub async fn prepare(
        &self,
        input: &Path,
        printer: &crate::config::Printer,
        options: &Options,
        kind: OutputKind,
    ) -> Result<Prepared, String> {
        options.validate()?;
        for name in [
            &printer.printer_profile,
            &printer.print_profile,
            &printer.filament_profile,
        ]
        .into_iter()
        .flatten()
        {
            crate::backend::validate_profile_name(name)?;
        }
        let model = ModelKind::from_name(input).unwrap_or(ModelKind::ThreeMf);
        if model == ModelKind::Stl {
            self.check_stl(printer, options)?;
            // Only Orca writes the sliced 3MF itself. The others need the input's 3MF parts.
            if kind == OutputKind::ThreeMf && self.config.kind != "orcaslicer" {
                return Err(format!(
                    "Making a sliced 3MF from an STL is not supported yet with {}. Choose a .3mf file or use orcaslicer.",
                    self.config.kind
                ));
            }
        }
        let input = std::fs::canonicalize(input)
            .map_err(|e| format!("Cannot locate the {}: {e}", model.label()))?;
        let folder = input
            .parent()
            .ok_or_else(|| format!("Choose {} in a job folder.", model.a_label()))?;
        let gcode = folder.join("sliced.gcode");
        let archive = folder.join("sliced.3mf");
        if input.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.eq_ignore_ascii_case("sliced.3mf") || name.eq_ignore_ascii_case("sliced.gcode")
        }) {
            return Err("Choose an input filename other than sliced.3mf or sliced.gcode.".into());
        }
        // A successful command must create fresh output, including on retries.
        let settings = folder.join(parts::SETTINGS);
        for path in [&gcode, &archive, &folder.join("preview.png"), &settings] {
            match std::fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(format!("Cannot clear slicer output: {e}")),
            }
        }
        let datadir = self.config.datadir.as_deref().map(absolute).transpose()?;
        let shared: Vec<&Path> = std::iter::once(folder).chain(datadir.as_deref()).collect();
        let start = || {
            let mut command = flatpak::command(&self.executable, &shared);
            command
                .current_dir(folder)
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(datadir) = &datadir {
                command.arg(flag_value("--datadir", datadir));
            }
            #[cfg(unix)]
            command.process_group(0);
            command
        };
        let mut command = start();
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(self.config.timeout_seconds);
        let profiles = profiles(printer, options);
        let mut survey = None;
        let mut choice = None;
        if self.config.kind == "prusaslicer" {
            let names: Vec<_> = ["--printer-profile", "--print-profile", "--material-profile"]
                .into_iter()
                .zip(profiles)
                .filter_map(|(flag, name)| Some(format!("{flag}={}", name?)))
                .collect();
            command
                .args(["--export-gcode", "--no-binary-gcode"])
                .arg(flag_value("--output", &gcode))
                .args(&names);
            if model == ModelKind::ThreeMf {
                let mut ask = start();
                ask.args(&names)
                    .arg(flag_value("--save", &settings))
                    .arg("--info")
                    .arg(&input);
                let (status, list, err) = self.run(&mut ask, deadline, parts::MAX_LIST).await?;
                let (model, saved) = (input.clone(), settings.clone());
                let (placed, wanted, center, list) = tokio::task::spawn_blocking(move || {
                    let center = parts::center(&saved);
                    let _ = std::fs::remove_file(&saved);
                    let wanted = parts::wanted(&list, &model);
                    (parts::placed(&model), wanted, center, list)
                })
                .await
                .map_err(|_| "Cannot read the model.".to_string())?;
                if !status.success() && !placed {
                    // Without an answer, a lost part would not be noticed.
                    return Err(failure::failed(&self.config.kind, status, &list, &err));
                }
                let center = center.filter(|_| !placed);
                if let Some(center) = &center {
                    command.arg(format!("--center={center}"));
                }
                let wanted = wanted.filter(|_| status.success());
                survey = Some((wanted, placed, center.is_some()));
            }
        } else if self.config.kind == "cura" {
            if profiles.iter().any(|profile| profile.is_some()) {
                return Err(CURA_NAMES.into());
            }
            command.arg("slice");
            for path in self.config.definition.iter().chain(&self.config.settings) {
                command.arg("-j").arg(absolute(path)?);
            }
            command.arg("-o").arg(&gcode).arg("-l");
        } else {
            let root = self
                .config
                .datadir
                .clone()
                .or_else(|| orca_data_folder(&self.executable))
                .ok_or("Cannot find OrcaSlicer data. Set slicer.datadir.")?;
            let root = absolute(&root)?;
            let mut settings = Vec::new();
            for (category, name) in ["machine", "process", "filament"].into_iter().zip(profiles) {
                if let Some(name) = name {
                    let lookup_root = root.clone();
                    let lookup_name = name.clone();
                    let lookup_folder = folder.to_path_buf();
                    let path = tokio::task::spawn_blocking(move || {
                        preset(&lookup_root, category, &lookup_name, &lookup_folder)
                    })
                    .await
                    .map_err(|_| "Cannot search Orca presets.".to_string())??;
                    refuse_semicolon(&path)?;
                    if category == "filament" {
                        command.arg(flag_value("--load-filaments", path));
                    } else {
                        settings.push(path);
                    }
                }
            }
            if let [machine, process] = settings.as_mut_slice() {
                let (printer, print) = (machine.clone(), process.clone());
                let job = folder.to_path_buf();
                let fitted =
                    tokio::task::spawn_blocking(move || pair::fit_files(&printer, &print, &job))
                        .await
                        .map_err(|_| "Cannot search Orca presets.".to_string())??;
                if let Some(fitted) = fitted {
                    refuse_semicolon(&fitted)?;
                    *process = fitted;
                }
            }
            if !settings.is_empty() {
                let mut joined = OsString::new();
                for path in settings {
                    if !joined.is_empty() {
                        joined.push(";");
                    }
                    joined.push(path);
                }
                command.arg(flag_value("--load-settings", joined));
            }
            if model == ModelKind::ThreeMf {
                let project = input.clone();
                choice = tokio::task::spawn_blocking(move || plates::choose(&project))
                    .await
                    .map_err(|_| "Cannot read the model.".to_string())?;
            }
            let plate = choice.as_ref().map_or(0, |choice| choice.plate);
            command
                .arg(format!("--slice={plate}"))
                .arg("--export-3mf=sliced.3mf")
                .arg(flag_value("--outputdir", folder));
        }
        command.arg(&input);
        let orca = self.config.kind == "orcaslicer";
        let mut newer = false;
        let mut again = true;
        loop {
            let (status, out, err) = self.run(&mut command, deadline, 8192).await?;
            if status.success() {
                if !orca && !gcode.exists() {
                    return Err(failure::no_output(&self.config.kind, &out, &err));
                }
                break;
            }
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            let (all_out, all_err) = (text(&out), text(&err));
            // Neither refusal has sliced anything yet, so running it once more is safe.
            if orca && !newer && orca::newer_project(&all_out) {
                newer = true;
                command.arg(orca::ALLOW_NEWER);
                continue;
            }
            if orca && again && orca::never_started(&all_out, &all_err) {
                again = false;
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            return Err(failure::failed(&self.config.kind, status, &out, &err));
        }
        let (mut prepared, plates, checked, raised) = tokio::task::spawn_blocking(move || {
            let raised = (model == ModelKind::ThreeMf)
                .then(|| placement::note(&input))
                .flatten();
            if !orca {
                let mut notes = Vec::new();
                if let Some((wanted, placed, centered)) = survey {
                    let printed = std::fs::File::open(&gcode)
                        .and_then(parts::counts)
                        .map_err(|e| format!("Cannot read or save slicer output: {e}"))?
                        .parts;
                    notes.extend(parts::compare(
                        "PrusaSlicer",
                        wanted,
                        printed,
                        placed && crate::plates::part_count(&input).is_none(),
                    )?);
                    notes.extend(centered.then(parts::centered_note));
                } else if model == ModelKind::ThreeMf {
                    // CuraEngine is not asked about the parts.
                    notes.extend(parts::compare("CuraEngine", None, None, true)?);
                }
                let prepared = output::finish(&input, &gcode, &archive, kind, false)?;
                return Ok((prepared, 1, notes, raised));
            }
            // The first plate can be empty, and then has no G-code.
            let plates = output::sliced_plates(&archive)?;
            let plate = plates.first().copied().unwrap_or(1);
            let mut notes = Vec::new();
            if model == ModelKind::ThreeMf {
                let (all, printed) = parts::plated(&input, &archive);
                // Of one plate, the slicer saves only the parts on it.
                let wanted = choice.as_ref().map_or(all, |choice| Some(choice.wanted));
                let placed = parts::placed(&input);
                notes.extend(parts::compare(
                    "OrcaSlicer",
                    wanted,
                    printed,
                    placed && crate::plates::part_count(&input).is_none(),
                )?);
            }
            let prepared = output::finish_plate(&input, &gcode, &archive, kind, true, plate)?;
            let count = choice.map_or(plates.len(), |choice| choice.plates);
            Ok::<_, String>((prepared, count, notes, raised))
        })
        .await
        .map_err(|_| "Cannot read slicer output.".to_string())??;
        if model == ModelKind::Stl {
            prepared.estimate.note = Some("STL files have no units or print settings: millimetres are assumed, and all settings come from the slicer presets.".into());
        }
        for note in [
            (plates > 1).then(|| orca::plates_note(plates, prepared.plate)),
            newer.then(orca::newer_note),
            raised,
        ]
        .into_iter()
        .flatten()
        .chain(checked)
        {
            let all = prepared.estimate.note.get_or_insert_with(String::new);
            if !all.is_empty() {
                all.push(' ');
            }
            all.push_str(&note);
        }
        Ok(prepared)
    }

    /// Runs the slicer once and returns its exit status and the end of its two outputs.
    async fn run(
        &self,
        command: &mut tokio::process::Command,
        deadline: tokio::time::Instant,
        keep: usize,
    ) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), String> {
        let mut child = command
            .spawn()
            .map_err(|e| format!("Cannot run slicer: {e}. Set slicer.path to its executable."))?;
        // Declared after the child, so it is dropped while the child still holds its ID.
        #[cfg(unix)]
        let mut group = SlicerGroup::new(&child);
        let stdout = child.stdout.take().ok_or("Cannot capture slicer stdout.")?;
        let stderr = child.stderr.take().ok_or("Cannot capture slicer stderr.")?;
        // Drain both pipes even after the retained tail is full.
        let mut out = Vec::new();
        let mut err = Vec::new();
        let run = async {
            let (stdout, stderr) =
                tokio::join!(tail(stdout, &mut out, keep), tail(stderr, &mut err, keep));
            // Wait last: until then the system cannot give the slicer's process ID, and so
            // its group ID, to another program, and the cleanup below can only reach it.
            let status = child.wait().await;
            stdout?;
            stderr?;
            status.map_err(|e| format!("Cannot wait for slicer: {e}"))
        };
        let status = match tokio::time::timeout_at(deadline, run).await {
            Ok(result) => result?,
            Err(_) => {
                #[cfg(unix)]
                group.kill();
                let _ = child.kill().await;
                return Err(format!(
                    "Slicer timed out after {} seconds. Check profiles or set slicer.timeout_seconds.\nstdout:\n{}\nstderr:\n{}",
                    self.config.timeout_seconds,
                    last_lines(&out),
                    last_lines(&err)
                ));
            }
        };
        #[cfg(unix)]
        {
            group.release();
        }
        Ok((status, out, err))
    }
}

/// The printer, print and filament presets of one job: its own choice, else the printer's.
fn profiles<'a>(
    printer: &'a crate::config::Printer,
    options: &'a Options,
) -> [Option<&'a String>; 3] {
    [
        options
            .printer_profile
            .as_ref()
            .or(printer.printer_profile.as_ref()),
        options
            .print_profile
            .as_ref()
            .or(printer.print_profile.as_ref()),
        options
            .filament_profile
            .as_ref()
            .or(printer.filament_profile.as_ref()),
    ]
}

async fn tail(
    mut reader: impl AsyncRead + Unpin,
    result: &mut Vec<u8>,
    keep: usize,
) -> Result<(), String> {
    let mut buffer = [0; 8192];
    loop {
        let count = reader
            .read(&mut buffer)
            .await
            .map_err(|_| "Cannot read slicer diagnostics.")?;
        if count == 0 {
            return Ok(());
        }
        result.extend_from_slice(
            buffer
                .get(..count)
                .ok_or("Cannot read slicer diagnostics.")?,
        );
        let excess = result.len().saturating_sub(keep);
        result.drain(..excess);
    }
}
/// The most characters of one diagnostic line that are shown. A preset with settings the slicer
/// does not know makes it write lines of several KiB.
const MAX_LINE: usize = 400;

fn last_lines(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<_> = text.lines().rev().take(20).collect();
    lines.reverse();
    lines
        .into_iter()
        .map(|line| line.chars().take(MAX_LINE).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}
fn absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .map_err(|_| "Cannot locate the working folder.".into())
    }
}

fn executable(config: &Config) -> Result<PathBuf, String> {
    executable_candidates(
        config,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref().map(Path::new),
    )?
    .into_iter()
    .find(|path| is_executable(path))
    .ok_or_else(|| {
        format!(
            "Cannot find {}. Install it separately and set slicer.path to its executable.",
            config.kind
        )
    })
    .and_then(|path| absolute(&path))
}

/// The executable a slicer would start, and where it was looked for: the configured path, or
/// the folders searched. Starts nothing.
pub(crate) fn locate(config: &Config) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut searched = executable_candidates(
        config,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref().map(Path::new),
    )
    .unwrap_or_default();
    if config.path.is_none() {
        let mut seen = std::collections::HashSet::new();
        searched = searched
            .iter()
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .filter(|folder| seen.insert(folder.clone()))
            .take(64)
            .collect();
    }
    (executable(config).ok(), searched)
}

fn executable_candidates(
    config: &Config,
    paths: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let _ = home;
    let names: &[&str] = if config.kind == "prusaslicer" {
        &["prusa-slicer-console", "prusa-slicer", "PrusaSlicer"]
    } else if config.kind == "cura" {
        &["CuraEngine"]
    } else {
        &["orca-slicer", "OrcaSlicer"]
    };
    let mut candidates = Vec::new();
    if let Some(path) = &config.path {
        candidates.push(absolute(path)?);
    } else {
        if let Some(paths) = paths {
            for dir in std::env::split_paths(paths) {
                for name in names {
                    candidates.push(dir.join(if cfg!(windows) {
                        format!("{name}.exe")
                    } else {
                        (*name).into()
                    }));
                }
            }
        }
        let app = if config.kind == "prusaslicer" {
            "PrusaSlicer"
        } else {
            "OrcaSlicer"
        };
        #[cfg(target_os = "macos")]
        for base in [
            PathBuf::from("/Applications"),
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join("Applications"),
        ] {
            // CuraEngine has its own options, so never start another slicer in its place.
            if config.kind == "cura" {
                break;
            }
            candidates.push(base.join(format!("{app}.app/Contents/MacOS/{app}")));
            candidates.push(base.join(format!(
                "Original Prusa Drivers/{app}.app/Contents/MacOS/{app}"
            )));
        }
        #[cfg(windows)]
        for base in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
        {
            for name in names {
                candidates.push(PathBuf::from(&base).join(app).join(format!("{name}.exe")));
                candidates.push(
                    PathBuf::from(&base)
                        .join("Prusa3D")
                        .join(app)
                        .join(format!("{name}.exe")),
                );
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        for base in ["/usr/bin", "/usr/local/bin", "/opt"] {
            for name in names {
                candidates.push(PathBuf::from(base).join(name));
                candidates.push(PathBuf::from(base).join(app).join(name));
            }
        }
    }
    #[cfg(target_os = "linux")]
    if config.path.is_none() && config.kind != "cura" {
        candidates.extend(flatpak_candidates(&config.kind, home));
    }
    Ok(candidates)
}
#[cfg(target_os = "linux")]
const ORCA_FLATPAK_IDS: &[&str] = &[
    "io.github.softfever.OrcaSlicer",
    "com.orcaslicer.OrcaSlicer",
];

#[cfg(target_os = "linux")]
fn flatpak_candidates(kind: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let ids = if kind == "prusaslicer" {
        &["com.prusa3d.PrusaSlicer"][..]
    } else {
        ORCA_FLATPAK_IDS
    };
    let mut roots = vec![PathBuf::from("/var/lib/flatpak/exports/bin")];
    if let Some(home) = home {
        roots.push(home.join(".local/share/flatpak/exports/bin"));
    }
    roots
        .into_iter()
        .flat_map(|root| ids.iter().map(move |id| root.join(id)))
        .collect()
}

fn orca_data_folder(executable: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(folder) = flatpak_data_folder(executable, ORCA_FLATPAK_IDS, "OrcaSlicer") {
        return Some(folder);
    }
    let _ = executable;
    data_folder("OrcaSlicer")
}

#[cfg(target_os = "linux")]
fn flatpak_data_folder(executable: &Path, ids: &[&str], app: &str) -> Option<PathBuf> {
    let id = executable.file_name().and_then(|n| n.to_str())?;
    if !ids.contains(&id) {
        return None;
    }
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join(".var/app")
            .join(id)
            .join("config")
            .join(app)
    })
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}
fn data_folder(app: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base =
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
    base.map(|p| p.join(app))
}

struct CatalogEntry {
    path: PathBuf,
    name: String,
    /// A base preset other presets inherit from; the slicer does not offer it for selection.
    base: bool,
    /// Below the `user` folder, so not one that came with the slicer.
    own: bool,
}

const MAX_PRESET_ENTRIES: usize = 20000;

/// Every named Orca preset of one category below the data folder's `user` and `system`.
fn catalog(
    root: &Path,
    category: &str,
    total_bytes: &mut usize,
    searched: &str,
) -> Result<Vec<CatalogEntry>, String> {
    let roots = [root.join("user"), root.join("system")];
    let mut stack: Vec<_> = roots.into_iter().map(|p| (p, 0)).collect();
    let mut count = 0;
    let mut catalog = Vec::new();
    while let Some((dir, depth)) = stack.pop() {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "Cannot search Orca presets in {}: {e}",
                    dir.display()
                ));
            }
        };
        for entry in entries {
            count += 1;
            if count > MAX_PRESET_ENTRIES {
                return Err(format!("Too many Orca preset files. Searched {searched}."));
            }
            let entry = entry.map_err(|e| format!("Cannot list Orca presets: {e}"))?;
            let ty = entry
                .file_type()
                .map_err(|e| format!("Cannot check Orca preset: {e}"))?;
            let path = entry.path();
            if ty.is_dir() && depth < 8 {
                stack.push((path, depth + 1));
                continue;
            }
            if !ty.is_file()
                || path
                    .extension()
                    .is_none_or(|e| !e.eq_ignore_ascii_case("json"))
                || !path
                    .ancestors()
                    .skip(1)
                    .take(depth + 1)
                    .any(|p| p.file_name().is_some_and(|n| n == category))
            {
                continue;
            }
            let value = read_preset(&path, total_bytes)?;
            if orca::is_model(&value) {
                continue;
            }
            if let Some(name) = value.get("name").and_then(|v| v.as_str()) {
                let base = value.get("instantiation").and_then(|v| v.as_str()) == Some("false");
                catalog.push(CatalogEntry {
                    own: path.starts_with(root.join("user")),
                    path,
                    name: name.to_string(),
                    base,
                });
            }
        }
    }
    parents::drop_unlisted(root, category, &mut catalog);
    Ok(catalog)
}

/// Orca reads several settings files from one option, separated by semicolons.
fn refuse_semicolon(path: &Path) -> Result<(), String> {
    if path.to_string_lossy().contains(';') {
        return Err("Orca preset paths cannot contain semicolons. Move slicer.datadir.".into());
    }
    Ok(())
}

/// Whether an Orca lookup failed because a file or folder could not be read, so that what a
/// job would find is not known. Every other failure is in what was read. These are the
/// openings of the messages `catalog` and `read_preset` give for a failed read.
fn unreadable(message: &str) -> bool {
    [
        "Cannot search Orca presets in ",
        "Cannot list Orca presets: ",
        "Cannot check Orca preset: ",
        "Cannot open Orca preset: ",
        "Cannot read Orca preset: ",
    ]
    .iter()
    .any(|start| message.starts_with(start))
}

/// The folders an Orca preset is looked for in, for messages.
fn searched(root: &Path, category: &str) -> String {
    format!(
        "{} and {} (category {category})",
        root.join("user").display(),
        root.join("system").display()
    )
}

/// The preset file for one job. Inherited settings are merged into a file in `folder`.
fn preset(root: &Path, category: &str, name: &str, folder: &Path) -> Result<PathBuf, String> {
    let searched = searched(root, category);
    let mut total_bytes = 0usize;
    let catalog = catalog(root, category, &mut total_bytes, &searched)?;
    let found =
        resolve(&catalog, category, name, &searched, total_bytes).map_err(LookupError::message)?;
    let Some(bytes) = found.merged else {
        return Ok(found.path);
    };
    let path = folder.join(format!("dutchman-{category}.json"));
    std::fs::write(&path, bytes).map_err(|e| format!("Cannot save resolved Orca preset: {e}"))?;
    Ok(path)
}

struct Resolved {
    path: PathBuf,
    /// The preset with everything it inherits, when it inherits anything.
    merged: Option<Vec<u8>>,
}

enum LookupError {
    /// No preset has this name: the wanted one, or one it inherits from.
    Missing {
        name: String,
        message: String,
    },
    Refused(String),
}

impl LookupError {
    fn message(self) -> String {
        match self {
            Self::Missing { message, .. } | Self::Refused(message) => message,
        }
    }
}

impl From<String> for LookupError {
    fn from(message: String) -> Self {
        Self::Refused(message)
    }
}

impl From<&str> for LookupError {
    fn from(message: &str) -> Self {
        Self::Refused(message.into())
    }
}

/// Finds a preset in the catalog and follows its inheritance. Writes nothing.
fn resolve(
    catalog: &[CatalogEntry],
    category: &str,
    name: &str,
    searched: &str,
    mut total_bytes: usize,
) -> Result<Resolved, LookupError> {
    let asked = |child: Option<&str>| {
        child.map_or_else(String::new, |child| {
            format!(
                " Profile \"{}\" inherits from it.",
                crate::terminal_line(child)
            )
        })
    };
    let missing = |name: &str, child: Option<&str>| {
        let message = format!(
            "Orca profile \"{}\" was not found.{} Searched {searched}. Set slicer.datadir to the slicer's data folder. Run `dutchman-print profiles` to list preset names.", crate::terminal_line(name), asked(child)
        );
        LookupError::Missing {
            name: name.to_string(),
            message,
        }
    };
    let choose =
        |name: &str, child: Option<(&CatalogEntry, &Path)>| -> Result<usize, LookupError> {
            let found = parents::candidates(catalog, name, child);
            let child = child.map(|(entry, _)| entry.name.as_str());
            if found.len() > 1 {
                let next = if child.is_some() {
                    "Choose another profile."
                } else {
                    "Choose a unique preset name."
                };
                return Err(format!(
                    "Orca profile \"{}\" is ambiguous.{} Searched {searched}. {next}",
                    crate::terminal_line(name),
                    asked(child)
                )
                .into());
            }
            found.first().copied().ok_or_else(|| missing(name, child))
        };
    let mut index = choose(name, None)?;
    let mut chain = Vec::new();
    loop {
        if chain.len() >= 32 || chain.contains(&index) {
            return Err(format!(
                "Orca profile \"{}\" has cyclic inheritance or exceeds 32 presets. Save a preset with resolved settings.", crate::terminal_line(name)
            ).into());
        }
        chain.push(index);
        let entry = catalog.get(index).ok_or("Cannot locate Orca preset.")?;
        let path = &entry.path;
        let value = read_preset(path, &mut total_bytes)?;
        let parent = match value.get("inherits") {
            None | Some(serde_json::Value::Null) => "",
            Some(serde_json::Value::String(parent)) => parent,
            _ => return Err("Orca preset inheritance is not supported yet. Save a preset with resolved settings.".into()),
        };
        if parent.is_empty() {
            break;
        }
        let vendor = path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == category))
            .and_then(Path::parent);
        let vendor = vendor.ok_or("Cannot locate Orca preset.")?;
        index = choose(parent, Some((entry, vendor)))?;
    }
    let single = chain.len() == 1;
    let chosen = chain
        .first()
        .and_then(|index| catalog.get(*index))
        .map(|entry| entry.path.clone())
        .ok_or("Cannot locate Orca preset.")?;
    // What the slicer knows a printer preset of the user by: the built-in preset it is based on.
    let own = chain
        .first()
        .and_then(|index| catalog.get(*index))
        .is_some_and(|entry| entry.own);
    let base = chain
        .iter()
        .filter_map(|index| catalog.get(*index))
        .find(|entry| !entry.own && !entry.base)
        .or_else(|| chain.last().and_then(|index| catalog.get(*index)))
        .map(|entry| entry.name.clone());
    let mut resolved = serde_json::Map::new();
    for index in chain.into_iter().rev() {
        let path = &catalog.get(index).ok_or("Cannot locate Orca preset.")?.path;
        let value = read_preset(path, &mut total_bytes)?;
        let value = value
            .as_object()
            .ok_or("Cannot read Orca preset settings.")?;
        resolved.extend(value.clone());
        resolved.remove("inherits");
        if serde_json::to_vec(&resolved)
            .map_err(|_| "Cannot encode Orca preset settings.")?
            .len()
            > 1 << 20
        {
            return Err("Resolved Orca preset exceeds 1 MiB.".into());
        }
    }
    let reset = category == "machine" && orca::reset_each_layer(&mut resolved);
    let based = match base {
        Some(base) if category == "machine" && own => pair::keep_base(&mut resolved, &base),
        _ => false,
    };
    // A complete preset that needs no change is used where it is.
    if single && !reset && !based {
        return Ok(Resolved {
            path: chosen,
            merged: None,
        });
    }
    let bytes = serde_json::to_vec(&resolved).map_err(|_| "Cannot encode Orca preset settings.")?;
    if bytes.len() > 1 << 20 {
        return Err("Resolved Orca preset exceeds 1 MiB.".into());
    }
    Ok(Resolved {
        path: chosen,
        merged: Some(bytes),
    })
}

fn read_preset(path: &Path, total_bytes: &mut usize) -> Result<serde_json::Value, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| format!("Cannot open Orca preset: {e}"))?;
    let mut bytes = Vec::new();
    file.take((1 << 20) + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read Orca preset: {e}"))?;
    if bytes.len() > 1 << 20 {
        return Err("Orca preset exceeds 1 MiB.".into());
    }
    *total_bytes += bytes.len();
    if *total_bytes > 64 << 20 {
        return Err("Orca preset data exceeds 64 MiB. Choose a smaller preset data folder.".into());
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| format!("Cannot read Orca preset JSON: {}", path.display()))
}

// Preserve non-UTF-8 paths while keeping each option and its value in one argv entry.
fn flag_value(flag: &str, value: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut arg = OsString::from(flag);
    arg.push("=");
    arg.push(value);
    arg
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn diagnostics_read_failure_is_reported() {
        struct Broken;
        impl tokio::io::AsyncRead for Broken {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("synthetic read failure")))
            }
        }
        let mut retained = b"earlier diagnostics".to_vec();
        assert_eq!(
            tail(Broken, &mut retained, 8192).await.unwrap_err(),
            "Cannot read slicer diagnostics."
        );
        assert_eq!(retained, b"earlier diagnostics");
    }

    /// Writes an executable script from a child process, so no other test thread can hold it open
    /// for writing when it is run.
    #[cfg(unix)]
    fn write_script(path: &Path, text: &str) {
        use std::io::Write as _;
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
    }

    #[cfg(unix)]
    fn wrapper_slicer(folder: &Path, timeout_seconds: u64) -> (Slicer, PathBuf) {
        let script = folder.join("wrapper");
        // The shell waits for its child without replacing itself with it.
        write_script(
            &script,
            "#!/bin/sh\n(sleep 3; printf leaked > leaked) &\nprintf ready > ready\nwait\n",
        );
        let input = folder.join("input.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        (
            Slicer {
                config: Config {
                    kind: "prusaslicer".into(),
                    path: Some(script.clone()),
                    datadir: None,
                    definition: None,
                    settings: vec![],
                    timeout_seconds,
                },
                executable: script,
            },
            input,
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wrapper_descendant_is_killed_on_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let (slicer, input) = wrapper_slicer(dir.path(), 1);
        let error = slicer
            .prepare(
                &input,
                &crate::config::Printer::default(),
                &Options::default(),
                OutputKind::Gcode,
            )
            .await
            .err()
            .unwrap();
        assert!(error.starts_with("Slicer timed out after 1 seconds. Check profiles or set slicer.timeout_seconds.\nstdout:\n"), "{error}");
        assert!(dir.path().join("ready").exists());
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!dir.path().join("leaked").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wrapper_descendant_is_killed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let (slicer, input) = wrapper_slicer(dir.path(), 60);
        let printer = crate::config::Printer::default();
        let options = Options::default();
        let mut request = Box::pin(slicer.prepare(&input, &printer, &options, OutputKind::Gcode));
        let ready = tokio::select! {
            _ = &mut request => false,
            _ = async {
                tokio::time::timeout(Duration::from_secs(15), async {
                    while !dir.path().join("ready").exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap();
            } => true
        };
        assert!(ready, "Wrapper finished before cancellation");
        drop(request);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!dir.path().join("leaked").exists());
    }

    #[test]
    fn preset_catalog_entry_count_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        std::fs::create_dir(&user).unwrap();
        for i in 0..20_001 {
            std::fs::write(user.join(format!("{i}.txt")), b"").unwrap();
        }
        assert_eq!(
            preset(dir.path(), "machine", "A", dir.path()).unwrap_err(),
            format!(
                "Too many Orca preset files. Searched {} and {} (category machine).",
                user.display(),
                dir.path().join("system").display()
            )
        );
    }

    #[test]
    fn cura_never_falls_back_to_another_slicer() {
        let config = Config {
            kind: "cura".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 10,
        };
        let folder = std::ffi::OsStr::new("tools");
        for candidate in executable_candidates(&config, Some(folder), None).unwrap() {
            assert_eq!(candidate.file_stem().unwrap(), "CuraEngine");
        }
    }

    #[test]
    fn relative_paths_and_nonexecutable_files() {
        assert_eq!(
            absolute(Path::new("part.3mf")).unwrap(),
            std::env::current_dir().unwrap().join("part.3mf")
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain");
        std::fs::write(&path, b"synthetic").unwrap();
        #[cfg(unix)]
        assert!(!is_executable(&path));
        let config = Config {
            kind: "prusaslicer".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 10,
        };
        let candidates = executable_candidates(&config, None, None).unwrap();
        assert!(!candidates.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn preset_search_ignores_symlinked_catalogs() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside/machine");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("a.json"), br#"{"name":"A"}"#).unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside"), dir.path().join("user")).unwrap();
        assert_eq!(preset(dir.path(), "machine", "A", dir.path()).unwrap_err(), format!("Orca profile \"A\" was not found. Searched {} and {} (category machine). Set slicer.datadir to the slicer's data folder. Run `dutchman-print profiles` to list preset names.", dir.path().join("user").display(), dir.path().join("system").display()));
    }

    #[tokio::test]
    async fn semicolon_preset_path_is_refused_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data;folder");
        std::fs::create_dir_all(root.join("user/machine")).unwrap();
        std::fs::write(root.join("user/machine/a.json"), br#"{"name":"A"}"#).unwrap();
        let slicer = Slicer {
            config: Config {
                kind: "orcaslicer".into(),
                path: None,
                datadir: Some(root),
                definition: None,
                settings: vec![],
                timeout_seconds: 10,
            },
            executable: dir.path().join("must-not-run"),
        };
        let input = dir.path().join("input.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        let options = Options {
            printer_profile: Some("A".into()),
            ..Default::default()
        };
        assert_eq!(
            slicer
                .prepare(
                    &input,
                    &crate::config::Printer::default(),
                    &options,
                    OutputKind::Gcode
                )
                .await
                .err()
                .unwrap(),
            "Orca preset paths cannot contain semicolons. Move slicer.datadir."
        );
        assert!(!dir.path().join("sliced.gcode").exists());
    }

    #[test]
    fn configuration_refuses_incompatible_settings() {
        let mut config = Config {
            kind: "cura".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: Vec::new(),
            timeout_seconds: 10,
        };
        assert_eq!(
            config.validate().unwrap_err(),
            "Set slicer.definition to a CuraEngine definition JSON file."
        );
        config.datadir = Some(PathBuf::from("data"));
        assert_eq!(
            config.validate().unwrap_err(),
            "Cura does not use slicer.datadir. Set slicer.definition and slicer.settings."
        );
        config.datadir = None;
        config.definition = Some(PathBuf::new());
        config.settings = vec![PathBuf::new(); 33];
        assert_eq!(
            config.validate().unwrap_err(),
            "Use at most 32 Cura settings files."
        );
        config.settings.clear();
        assert_eq!(config.validate().unwrap_err(),
            "Cannot locate Cura definition or settings file. Set slicer.definition and slicer.settings to existing files.");
        config.kind = "prusaslicer".into();
        assert_eq!(
            config.validate().unwrap_err(),
            "Use slicer.definition and slicer.settings only with kind cura."
        );
        config.definition = None;
        for timeout in [0, 86401] {
            config.timeout_seconds = timeout;
            assert_eq!(
                config.validate().unwrap_err(),
                "Set slicer.timeout_seconds between 1 and 86400."
            );
        }
    }

    #[test]
    fn preset_errors_and_limits_are_actionable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let machine = root.join("system/Vendor/machine");
        std::fs::create_dir_all(&machine).unwrap();
        let file = machine.join("a.json");
        std::fs::write(&file, b"bad json").unwrap();
        assert_eq!(
            read_preset(&file, &mut 0).unwrap_err(),
            format!("Cannot read Orca preset JSON: {}", file.display())
        );
        std::fs::write(&file, vec![b' '; (1 << 20) + 1]).unwrap();
        assert_eq!(
            read_preset(&file, &mut 0).unwrap_err(),
            "Orca preset exceeds 1 MiB."
        );
        std::fs::write(&file, b"{}").unwrap();
        assert_eq!(
            read_preset(&file, &mut (64 << 20)).unwrap_err(),
            "Orca preset data exceeds 64 MiB. Choose a smaller preset data folder."
        );
        std::fs::write(&file, r#"{"name":"A","inherits":[]}"#).unwrap();
        assert_eq!(
            preset(root, "machine", "A", root).unwrap_err(),
            "Orca preset inheritance is not supported yet. Save a preset with resolved settings."
        );
        std::fs::write(&file, r#"{"name":"A"}"#).unwrap();
        std::fs::write(machine.join("b.json"), r#"{"name":"A"}"#).unwrap();
        assert!(preset(root, "machine", "A", root)
            .unwrap_err()
            .contains("is ambiguous"));
        std::fs::remove_file(machine.join("b.json")).unwrap();
        assert_eq!(preset(root, "machine", "A", root).unwrap(), file);
        // A regular file where a catalog directory belongs is a search error.
        std::fs::write(root.join("user"), b"").unwrap();
        assert!(preset(root, "machine", "A", root)
            .unwrap_err()
            .starts_with("Cannot search Orca presets in "));
    }

    #[tokio::test]
    async fn diagnostics_keep_only_bounded_tail_and_clean_lines() {
        let bytes = vec![b'x'; 20000];
        let mut retained = Vec::new();
        tail(bytes.as_slice(), &mut retained, 8192).await.unwrap();
        assert_eq!(retained, vec![b'x'; 8192]);
        let lines = (0..25)
            .map(|i| format!("{i}\0\t"))
            .collect::<Vec<_>>()
            .join("\n");
        let clean = last_lines(lines.as_bytes());
        assert_eq!(clean.lines().count(), 20);
        assert!(clean.starts_with("5\t\n"));
        assert!(!clean.contains('\0'));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn explicit_then_path_then_native_then_flatpak() {
        let mut config = Config {
            kind: "orcaslicer".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: Vec::new(),
            timeout_seconds: 10,
        };
        let home = Path::new("/example-home");
        let paths = std::ffi::OsStr::new("/first:/second");
        let candidates = executable_candidates(&config, Some(paths), Some(home)).unwrap();
        assert_eq!(
            candidates.first().unwrap(),
            &PathBuf::from("/first/orca-slicer")
        );
        let position = |p: &str| candidates.iter().position(|c| c == Path::new(p)).unwrap();
        assert!(position("/first/OrcaSlicer") < position("/second/orca-slicer"));
        assert!(position("/second/OrcaSlicer") < position("/usr/bin/orca-slicer"));
        assert!(
            position("/opt/OrcaSlicer/OrcaSlicer")
                < position("/var/lib/flatpak/exports/bin/io.github.softfever.OrcaSlicer")
        );
        assert!(
            position("/var/lib/flatpak/exports/bin/io.github.softfever.OrcaSlicer")
                < position("/var/lib/flatpak/exports/bin/com.orcaslicer.OrcaSlicer")
        );
        assert!(
            position("/var/lib/flatpak/exports/bin/com.orcaslicer.OrcaSlicer")
                < position(
                    "/example-home/.local/share/flatpak/exports/bin/io.github.softfever.OrcaSlicer"
                )
        );
        config.path = Some(PathBuf::from("/chosen"));
        assert_eq!(
            executable_candidates(&config, Some(paths), Some(home)).unwrap(),
            vec![PathBuf::from("/chosen")]
        );
        assert_eq!(
            flatpak_candidates("prusaslicer", Some(home)),
            vec![
                PathBuf::from("/var/lib/flatpak/exports/bin/com.prusa3d.PrusaSlicer"),
                home.join(".local/share/flatpak/exports/bin/com.prusa3d.PrusaSlicer")
            ]
        );
    }

    #[test]
    fn orca_inheritance_uses_vendor_defaults_and_bounds_cycles() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let vendor = root.join("system/Example/machine");
        let other = root.join("system/Other/machine");
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            vendor.join("base.json"),
            r#"{"name":"Base","speed":"50","height":"0.2"}"#,
        )
        .unwrap();
        std::fs::write(other.join("base.json"), r#"{"name":"Base","speed":"999"}"#).unwrap();
        std::fs::write(
            vendor.join("cube.json"),
            r#"{"name":"Cube","inherits":"Base","speed":"75"}"#,
        )
        .unwrap();
        let path = preset(root, "machine", "Cube", root).unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value.get("speed").unwrap(), "75");
        assert_eq!(value.get("height").unwrap(), "0.2");
        assert!(value.get("inherits").is_none());
        std::fs::write(
            vendor.join("base.json"),
            r#"{"name":"Base","inherits":"Cube"}"#,
        )
        .unwrap();
        assert!(preset(root, "machine", "Cube", root)
            .unwrap_err()
            .contains("cyclic"));
        std::fs::write(
            vendor.join("base.json"),
            r#"{"name":"Base","inherits":"Missing"}"#,
        )
        .unwrap();
        assert!(preset(root, "machine", "Cube", root)
            .unwrap_err()
            .contains("Missing"));
        for i in 0..33 {
            std::fs::write(vendor.join(format!("chain-{i}.json")), serde_json::json!({"name":format!("Chain {i}"), "inherits":format!("Chain {}", i+1)}).to_string()).unwrap();
        }
        assert!(preset(root, "machine", "Chain 0", root)
            .unwrap_err()
            .contains("32 presets"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn flatpak_data_matches_selected_app_id() {
        for id in ORCA_FLATPAK_IDS {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            assert_eq!(
                orca_data_folder(&PathBuf::from("/var/lib/flatpak/exports/bin").join(id)),
                Some(home.join(".var/app").join(id).join("config/OrcaSlicer"))
            );
        }
        assert_eq!(
            orca_data_folder(Path::new("/usr/bin/orca-slicer")),
            data_folder("OrcaSlicer")
        );
    }
}

#[cfg(test)]
mod listed_filesystem_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn isolated_home_fallback_and_removed_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "slicer::listed_filesystem_tests::isolated_environment_child",
                "--nocapture",
            ])
            .env("DUTCHMAN_SLICER_COVERAGE_CHILD", "1")
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .env("APPDATA", &home)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("isolated slicer assertions complete")
        );
    }

    #[tokio::test]
    async fn isolated_environment_child() {
        if std::env::var_os("DUTCHMAN_SLICER_COVERAGE_CHILD").is_none() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        #[cfg(target_os = "linux")]
        assert_eq!(
            data_folder("OrcaSlicer"),
            Some(home.join(".config/OrcaSlicer"))
        );
        let folder = std::env::current_dir().unwrap();
        let input = folder.join("input.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        let slicer = Slicer {
            config: Config {
                kind: "orcaslicer".into(),
                path: None,
                datadir: None,
                definition: None,
                settings: vec![],
                timeout_seconds: 10,
            },
            executable: folder.join("absent-slicer"),
        };
        let error = slicer
            .prepare(
                &input,
                &crate::config::Printer::default(),
                &Options::default(),
                OutputKind::Gcode,
            )
            .await
            .err()
            .unwrap();
        assert!(error.starts_with("Cannot run slicer: "), "{error}");
        assert!(!folder.join("sliced.gcode").exists());
        assert!(!folder.join("sliced.3mf").exists());
        #[cfg(unix)]
        {
            std::fs::remove_file(input).unwrap();
            std::fs::remove_dir(&folder).unwrap();
            assert_eq!(
                absolute(Path::new("relative")).unwrap_err(),
                "Cannot locate the working folder."
            );
        }
        let _ = home;
        println!("isolated slicer assertions complete");
    }

    #[tokio::test]
    async fn reserved_output_and_nonremovable_output_are_refused_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            kind: "prusaslicer".into(),
            path: None,
            datadir: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 10,
        };
        let s = Slicer {
            config,
            executable: dir.path().join("absent-executable"),
        };
        let p = crate::config::Printer::default();
        let input = dir.path().join("sliced.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        assert_eq!(
            s.prepare(&input, &p, &Options::default(), OutputKind::Gcode)
                .await
                .err()
                .unwrap(),
            "Choose an input filename other than sliced.3mf or sliced.gcode."
        );
        std::fs::remove_file(&input).unwrap();
        let input = dir.path().join("input.3mf");
        std::fs::write(&input, b"synthetic").unwrap();
        std::fs::create_dir(dir.path().join("sliced.gcode")).unwrap();
        assert!(s
            .prepare(&input, &p, &Options::default(), OutputKind::Gcode)
            .await
            .err()
            .unwrap()
            .starts_with("Cannot clear slicer output: "));
        std::fs::remove_dir(dir.path().join("sliced.gcode")).unwrap();
        assert!(s
            .prepare(&input, &p, &Options::default(), OutputKind::Gcode)
            .await
            .err()
            .unwrap()
            .starts_with("Cannot run slicer: "));
        let cura = Slicer {
            config: Config {
                kind: "cura".into(),
                ..s.config.clone()
            },
            executable: s.executable.clone(),
        };
        let options = Options {
            printer_profile: Some("Machine".into()),
            ..Options::default()
        };
        assert_eq!(cura.prepare(&input,&p,&options,OutputKind::Gcode).await.err().unwrap(), "Cura profile names are not supported yet. Remove printer, print and filament profile names and use slicer.definition and slicer.settings.");
        assert!(!is_executable(&dir.path().join("absent")));
        assert!(!is_executable(dir.path()));
    }
    #[test]
    fn missing_parent_and_oversize_merged_presets_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("user").join("machine");
        std::fs::create_dir_all(&machine).unwrap();
        std::fs::write(
            machine.join("a.json"),
            br#"{"name":"A","inherits":"Missing"}"#,
        )
        .unwrap();
        assert!(preset(dir.path(), "machine", "A", dir.path())
            .unwrap_err()
            .starts_with("Orca profile \"Missing\" was not found."));
        let parent = serde_json::json!({"name":"Parent","base":"x".repeat(600_000)});
        let child = serde_json::json!({"name":"A","inherits":"Parent","child":"x".repeat(600_000)});
        std::fs::write(machine.join("a.json"), serde_json::to_vec(&child).unwrap()).unwrap();
        std::fs::write(
            machine.join("parent.json"),
            serde_json::to_vec(&parent).unwrap(),
        )
        .unwrap();
        assert_eq!(
            preset(dir.path(), "machine", "A", dir.path()).unwrap_err(),
            "Resolved Orca preset exceeds 1 MiB."
        );
        #[cfg(unix)]
        assert!(read_preset(dir.path(), &mut 0)
            .unwrap_err()
            .starts_with("Cannot read Orca preset: "));
    }
}

#[cfg(test)]
mod exact_limit_tests {
    use super::*;
    #[test]
    fn preset_byte_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preset.json");
        let mut bytes = b"{}".to_vec();
        bytes.resize(1 << 20, b' ');
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_preset(&path, &mut 0).is_ok());
        bytes.push(b' ');
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(
            read_preset(&path, &mut 0).unwrap_err(),
            "Orca preset exceeds 1 MiB."
        );
    }
    #[test]
    fn preset_total_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preset.json");
        std::fs::write(&path, b"{}").unwrap();
        assert!(read_preset(&path, &mut ((64 << 20) - 2)).is_ok());
        assert_eq!(
            read_preset(&path, &mut ((64 << 20) - 1)).unwrap_err(),
            "Orca preset data exceeds 64 MiB. Choose a smaller preset data folder."
        );
    }
}

#[cfg(test)]
mod plain_profile_text_tests {
    use super::*;

    fn profile_error(mode: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("system/Vendor/machine");
        std::fs::create_dir_all(&machine).unwrap();
        let value = serde_json::json!({"name": "A\\B", "inherits": "A\\B"});
        if mode != "missing" {
            std::fs::write(machine.join("a.json"), value.to_string()).unwrap();
        }
        if mode == "ambiguous" {
            std::fs::write(machine.join("b.json"), value.to_string()).unwrap();
        }
        let error = preset(dir.path(), "machine", "A\\B", dir.path()).unwrap_err();
        (dir, error)
    }

    #[test]
    fn control_characters_in_a_profile_name_are_not_printed() {
        let dir = tempfile::tempdir().unwrap();
        let error = preset(dir.path(), "machine", "A\u{1b}[2J\n", dir.path()).unwrap_err();
        assert!(
            error.starts_with("Orca profile \"A [2J \" was not found."),
            "{error}"
        );
    }

    #[test]
    fn missing_profile_uses_plain_text() {
        let (dir, error) = profile_error("missing");
        assert_eq!(
            error,
            format!(
                r#"Orca profile "A\B" was not found. Searched {} and {} (category machine). Set slicer.datadir to the slicer's data folder. Run `dutchman-print profiles` to list preset names."#,
                dir.path().join("user").display(),
                dir.path().join("system").display()
            )
        );
    }

    #[test]
    fn ambiguous_profile_uses_plain_text() {
        let (dir, error) = profile_error("ambiguous");
        assert_eq!(
            error,
            format!(
                r#"Orca profile "A\B" is ambiguous. Searched {} and {} (category machine). Choose a unique preset name."#,
                dir.path().join("user").display(),
                dir.path().join("system").display()
            )
        );
    }

    #[test]
    fn cyclic_profile_uses_plain_text() {
        let (_dir, error) = profile_error("cyclic");
        assert_eq!(
            error,
            r#"Orca profile "A\B" has cyclic inheritance or exceeds 32 presets. Save a preset with resolved settings."#
        );
    }
}
