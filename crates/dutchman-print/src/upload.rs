//! Bounded 3MF, STL and G-code checks before job preparation.

mod comments;
mod gcode;
mod stl;

use dutchman_serve::upload::{unzip, ZipLimits};
use std::fs::{self, File};
use std::path::Path;

pub(crate) use gcode::text as text_gcode;
pub use stl::fuzz_stl;

/// The files Print accepts: models to slice, and text G-code that is already sliced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    ThreeMf,
    Stl,
    Gcode,
}

impl ModelKind {
    const ALL: [Self; 3] = [Self::ThreeMf, Self::Stl, Self::Gcode];

    /// The kind a file name claims. The contents are checked separately.
    pub fn from_name(path: &Path) -> Option<Self> {
        let ending = path.extension()?;
        Self::ALL
            .into_iter()
            .find(|kind| ending.eq_ignore_ascii_case(kind.ending()))
    }
    /// The kind of file kept in a job folder.
    pub(crate) fn stored(folder: &Path) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| folder.join(kind.file_name()).is_file())
            .unwrap_or(Self::ThreeMf)
    }
    fn ending(self) -> &'static str {
        match self {
            Self::ThreeMf => "3mf",
            Self::Stl => "stl",
            Self::Gcode => "gcode",
        }
    }
    /// The name of the model inside a job folder.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::ThreeMf => "input.3mf",
            Self::Stl => "input.stl",
            Self::Gcode => "input.gcode",
        }
    }
    /// How messages name this kind.
    pub fn label(self) -> &'static str {
        match self {
            Self::ThreeMf => "3MF",
            Self::Stl => "STL",
            Self::Gcode => "G-code",
        }
    }
    /// The label with its article.
    pub fn a_label(self) -> &'static str {
        match self {
            Self::ThreeMf => "a 3MF",
            Self::Stl => "an STL",
            Self::Gcode => "a G-code",
        }
    }
    pub fn content_type(self) -> &'static str {
        match self {
            Self::ThreeMf => "model/3mf",
            Self::Stl => "model/stl",
            Self::Gcode => "text/x.gcode",
        }
    }
}

/// Why binary G-code is refused. Its commands are packed in ways Print cannot read yet, so they
/// cannot be checked.
pub const BINARY_GCODE: &str = "This is not text G-code. Binary G-code (.bgcode) is not supported yet, because Print cannot read its commands to check them. In PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";

/// The refusal for a file name that Print does not take: `otherwise`, unless it names binary
/// G-code, which needs its own way out.
pub fn refused_name(path: &Path, otherwise: &'static str) -> &'static str {
    match path.extension() {
        Some(ending) if ending.eq_ignore_ascii_case("bgcode") => BINARY_GCODE,
        _ => otherwise,
    }
}

const ENDINGS: [&str; 4] = [".gcode.3mf", ".3mf", ".stl", ".gcode"];

/// Splits a file name before the ending that says what it holds, so that shortening the name
/// can keep it.
pub fn split_ending(name: &str) -> (&str, &str) {
    for ending in ENDINGS {
        let at = name.len().checked_sub(ending.len());
        if let Some((stem, found)) = at.and_then(|at| name.split_at_checked(at)) {
            if found.eq_ignore_ascii_case(ending) {
                return (stem, found);
            }
        }
    }
    (name, "")
}

/// Checks that the contents are a sound file of the kind its name claims.
/// `scratch` must be a new folder in the private job directory.
pub fn check_model(
    kind: ModelKind,
    path: &Path,
    scratch: &Path,
    limits: ZipLimits,
) -> Result<(), String> {
    check_model_for_service(kind, path, scratch, limits).map_err(|error| error.message)
}

pub(crate) fn check_model_for_service(
    kind: ModelKind,
    path: &Path,
    scratch: &Path,
    limits: ZipLimits,
) -> Result<(), CheckError> {
    match kind {
        ModelKind::ThreeMf => check_3mf_for_service(path, scratch, limits).map_err(|error| {
            if !error.storage && check_stl(path).is_ok() {
                "This is an STL, not a 3MF. Name it .stl, or send it as model/stl.".into()
            } else if !error.storage && check_gcode(path).is_ok() {
                "This is text G-code, not a 3MF. Name it .gcode, or send it as text/x.gcode.".into()
            } else {
                error
            }
        }),
        ModelKind::Stl => check_stl(path).map_err(|error| {
            if !error.storage && check_gcode(path).is_ok() {
                "This is text G-code, not an STL. Name it .gcode, or send it as text/x.gcode."
                    .into()
            } else {
                error
            }
        }),
        ModelKind::Gcode => check_gcode(path).map_err(|error| {
            if !error.storage && check_stl(path).is_ok() {
                "This is an STL, not G-code. Name it .stl, or send it as model/stl.".into()
            } else {
                error
            }
        }),
    }
}

fn check_gcode(path: &Path) -> Result<(), CheckError> {
    let file = File::open(path).map_err(|_| storage("Cannot read the G-code file."))?;
    gcode::check(std::io::BufReader::with_capacity(64 << 10, file))
}

/// Exercise the G-code scan without files.
pub(crate) fn fuzz_gcode(data: &[u8]) {
    let _ = gcode::check(data);
}

fn check_stl(path: &Path) -> Result<(), CheckError> {
    let unreadable = |_| storage("Cannot read the STL file.");
    let file = File::open(path).map_err(unreadable)?;
    let len = file.metadata().map_err(unreadable)?.len();
    stl::check(std::io::BufReader::with_capacity(64 << 10, file), len)
}

/// Checks a 3MF using the same path, entry, and expanded byte limits as project uploads.
/// `scratch` must be a new folder in the private job directory.
pub fn check_3mf(path: &Path, scratch: &Path, limits: ZipLimits) -> Result<(), String> {
    check_3mf_for_service(path, scratch, limits).map_err(|error| error.message)
}

pub(crate) struct CheckError {
    pub(crate) storage: bool,
    pub(crate) message: String,
}
impl From<&str> for CheckError {
    fn from(message: &str) -> Self {
        Self {
            storage: false,
            message: message.into(),
        }
    }
}
impl From<String> for CheckError {
    fn from(message: String) -> Self {
        Self {
            storage: false,
            message,
        }
    }
}
fn storage(message: &str) -> CheckError {
    CheckError {
        storage: true,
        message: message.into(),
    }
}

pub(crate) fn check_3mf_for_service(
    path: &Path,
    scratch: &Path,
    limits: ZipLimits,
) -> Result<(), CheckError> {
    let file = File::open(path).map_err(|_| storage("Cannot read the 3MF file."))?;
    inspect_3mf(file, limits.entries)?;
    fs::create_dir(scratch).map_err(|_| storage("Cannot create the 3MF check folder."))?;
    let result = (|| -> Result<(), CheckError> {
        let archive = scratch.join("check.zip");
        fs::copy(path, &archive).map_err(|_| storage("Cannot read the 3MF file."))?;
        unzip(&archive, scratch, &mut { limits })?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(scratch);
    result
}

fn inspect_3mf(reader: impl std::io::Read + std::io::Seek, entries: usize) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(reader).map_err(|_| "Choose a 3MF zip file.")?;
    if zip.len() > entries {
        return Err("The 3MF holds too many zip entries.".into());
    }
    let mut model = false;
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|_| "Cannot read the 3MF zip entries.")?;
        if let Some(name) = entry.enclosed_name() {
            model |= !entry.is_symlink()
                && !entry.is_dir()
                && name.parent() == Some(Path::new("3D"))
                && name.extension().is_some_and(|ext| ext == "model");
        }
    }
    if !model {
        return Err("Choose a 3MF zip with a 3D/*.model part.".into());
    }
    Ok(())
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let _ = inspect_3mf(std::io::Cursor::new(data), 128);
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use std::io::Write as _;
    #[test]
    fn zip_entry_limit_and_one_past() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.3mf");
        for count in [2, 3] {
            let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
            for i in 0..count {
                zip.start_file(
                    format!("3D/{i}.model"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                zip.write_all(b"model").unwrap();
            }
            zip.finish().unwrap();
            let result = check_3mf(
                &path,
                &dir.path().join("check"),
                ZipLimits {
                    entries: 2,
                    bytes: 1024,
                },
            );
            if count == 2 {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err(), "The 3MF holds too many zip entries.");
            }
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use std::io::{Cursor, Write as _};

    #[test]
    fn corrupt_local_header_refuses_entries_before_creating_scratch() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "3D/synthetic.model",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"synthetic model").unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();
        bytes[..4].fill(0);
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.3mf");
        let scratch = dir.path().join("scratch");
        fs::write(&input, bytes).unwrap();
        assert_eq!(
            check_3mf(&input, &scratch, crate::StorageConfig::default().zip).unwrap_err(),
            "Cannot read the 3MF zip entries."
        );
        assert!(!scratch.exists());
    }
}
