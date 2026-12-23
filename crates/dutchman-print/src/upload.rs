//! Bounded 3MF, STL and G-code checks before job preparation.

mod bgcode;
mod comments;
mod gcode;
mod stl;

use crate::backend::Error;
use axum::body::Bytes;
use dutchman_serve::upload::{unzip, ZipLimits};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;

pub use bgcode::fuzz_bgcode;
pub(crate) use gcode::text as text_gcode;
pub use stl::fuzz_stl;

/// The files Print accepts: models to slice, and G-code that is already sliced, as text or binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    ThreeMf,
    Stl,
    Gcode,
    Bgcode,
}

impl ModelKind {
    const ALL: [Self; 4] = [Self::ThreeMf, Self::Stl, Self::Gcode, Self::Bgcode];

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
            Self::Bgcode => "bgcode",
        }
    }
    /// The name of the model inside a job folder.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::ThreeMf => "input.3mf",
            Self::Stl => "input.stl",
            Self::Gcode => "input.gcode",
            Self::Bgcode => "input.bgcode",
        }
    }
    /// How messages name this kind.
    pub fn label(self) -> &'static str {
        match self {
            Self::ThreeMf => "3MF",
            Self::Stl => "STL",
            Self::Gcode => "G-code",
            Self::Bgcode => "binary G-code",
        }
    }
    /// The label with its article.
    pub fn a_label(self) -> &'static str {
        match self {
            Self::ThreeMf => "a 3MF",
            Self::Stl => "an STL",
            Self::Gcode => "a G-code",
            Self::Bgcode => "a binary G-code",
        }
    }
    pub fn content_type(self) -> &'static str {
        match self {
            Self::ThreeMf => "model/3mf",
            Self::Stl => "model/stl",
            Self::Gcode => "text/x.gcode",
            Self::Bgcode => "application/x-bgcode",
        }
    }
}

/// Why binary G-code is refused for a printer that does not take it, and how a refusal starts
/// when a PrusaLink printer's `.bgcode` file cannot be read.
pub const BINARY_GCODE: &str = "This is not text G-code. Binary G-code (.bgcode) is not supported yet, because Print cannot read its commands to check them. In PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";
/// The most bytes of a file that is sent to a printer.
const MAX_SENT: u64 = 200 << 20;

fn unreadable_binary(reason: &str) -> String {
    format!("{BINARY_GCODE} Print could not read this .bgcode file: {reason}.")
}

/// Unpacks binary G-code and checks what it holds as text G-code is checked.
pub(crate) fn decode_binary(bytes: &[u8]) -> Result<bgcode::Decoded, String> {
    let decoded = bgcode::decode(bytes).map_err(unreadable_binary)?;
    gcode::check(decoded.text.as_slice()).map_err(|error| {
        if error.message == BINARY_GCODE {
            unreadable_binary("its commands hold bytes that are not text")
        } else {
            error.message
        }
    })?;
    Ok(decoded)
}

/// Reads a `.bgcode` file, up to the most that is sent to a printer.
pub(crate) fn read_binary(path: &Path) -> Result<Vec<u8>, CheckError> {
    let unreadable = |_| storage("Cannot read the binary G-code file.");
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(unreadable)?
        .take(MAX_SENT + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > MAX_SENT {
        return Err(
            "A binary G-code file over 200 MiB is not supported yet. Slice a smaller job.".into(),
        );
    }
    Ok(bytes)
}

/// Whether these `.bgcode` bytes can be read and pass the checks of text G-code.
pub fn check_bgcode_bytes(bytes: &[u8]) -> Result<(), String> {
    decode_binary(bytes).map(drop)
}

/// The text of these `.bgcode` bytes, for the checks that are made again before Start. The bytes
/// that are sent stay as they are.
pub(crate) async fn binary_text(bytes: Bytes) -> Result<Bytes, Error> {
    tokio::task::spawn_blocking(move || {
        decode_binary(&bytes)
            .map(|decoded| Bytes::from(decoded.text))
            .map_err(Error::Refused)
    })
    .await
    .map_err(|_| Error::Failed("Cannot read the sliced file. Prepare it again.".into()))?
}

const ENDINGS: [&str; 5] = [".gcode.3mf", ".3mf", ".stl", ".gcode", ".bgcode"];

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
        ModelKind::Bgcode => decode_binary(&read_binary(path)?)
            .map(drop)
            .map_err(CheckError::from),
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
