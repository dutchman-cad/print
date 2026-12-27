//! Bounded 3MF, STL and G-code checks before job preparation.

pub(crate) mod bgcode;
mod comments;
mod gcode;
mod stl;

use crate::backend::Error;
use axum::body::Bytes;
use dutchman_serve::upload::{unzip, ZipLimits};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;
use tokio::sync::{Semaphore, SemaphorePermit};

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

/// Why binary G-code is refused for a printer that does not take it, or when its name or content
/// type says it is text.
pub const BINARY_GCODE: &str = "This is not text G-code. Binary G-code (.bgcode) is not supported yet, because Print cannot read its commands to check them. In PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";
/// Why binary G-code is refused under a name or content type that says it is text.
const BINARY_NAMED_TEXT: &str = "This is not text G-code. It is binary G-code (.bgcode). For a PrusaLink printer, name the file .bgcode, or send it as application/x-bgcode. Other printers do not take binary G-code yet: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.";
/// The most bytes of a file that is sent to a printer.
const MAX_SENT: u64 = 200 << 20;

fn unreadable_binary(reason: &str) -> String {
    format!("Print could not check this binary G-code (.bgcode) file: {reason}. Slice it again, or export text G-code: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file.")
}

/// Whether sliced G-code, text or binary, names no printer model, so that it can only go to the printer it is
/// added for. A name that cannot be read is left to the server, which explains it.
pub fn names_no_printer(gcode: &[u8]) -> bool {
    let unpacked = gcode.starts_with(b"GCDE").then(|| decode_binary(gcode));
    let text = match &unpacked {
        Some(Ok(decoded)) => decoded.text.as_slice(),
        Some(Err(_)) => return false,
        None => gcode,
    };
    matches!(crate::sliced_model::name(text, None), Ok(None))
}

/// Unpacks binary G-code and checks what it holds as text G-code is checked.
pub(crate) fn decode_binary(bytes: &[u8]) -> Result<bgcode::Decoded, String> {
    let decoded = bgcode::decode(bytes).map_err(unreadable_binary)?;
    gcode::check(decoded.text.as_slice()).map_err(|error| {
        if error.message == BINARY_GCODE || error.message == BINARY_NAMED_TEXT {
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

/// A binary file of a few hundred KiB can unpack to 200 MiB, so only this many are unpacked at
/// once. Whoever holds a turn waits for nothing else, so no turn can be waited for forever.
static UNPACKS: Semaphore = Semaphore::const_new(2);

/// A turn to unpack. It goes into the thread that unpacks, which runs on when a request is
/// dropped, and is kept as long as the unpacked text.
pub(crate) type Turn = Option<SemaphorePermit<'static>>;

pub(crate) async fn unpack_turn(kind: ModelKind) -> Turn {
    if kind != ModelKind::Bgcode {
        return None;
    }
    // This semaphore is never closed.
    UNPACKS.acquire().await.ok()
}

/// The text of these `.bgcode` bytes, for the checks that are made again before Start, and the
/// turn to drop with it. The bytes that are sent stay as they are.
pub(crate) async fn binary_text(bytes: Bytes) -> Result<(Bytes, Turn), Error> {
    let turn = unpack_turn(ModelKind::Bgcode).await;
    tokio::task::spawn_blocking(move || {
        decode_binary(&bytes)
            .map(|decoded| (Bytes::from(decoded.text), turn))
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
    if zip.has_duplicate_names() || !spelled_once(&zip) {
        return Err("The 3MF has two zip entries with the same name, also counting upper and lower case and ways of writing a path, so Print and the printer might read different ones. Export the file again.".into());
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

/// An entry name as a printer might look it up: without case, and with the path written one way.
fn spelling(name: &str) -> String {
    let mut parts = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part.to_lowercase()),
        }
    }
    parts.join("/")
}

/// Whether no two entries have one name, as stored and as this program reads it.
fn spelled_once<R>(zip: &zip::ZipArchive<R>) -> bool
where
    R: std::io::Read + std::io::Seek,
{
    let mut stored = BTreeSet::new();
    let mut read = BTreeSet::new();
    zip.file_names_raw()
        .all(|name| stored.insert(spelling(&String::from_utf8_lossy(name))))
        && zip
            .file_names()
            .flatten()
            .all(|name| read.insert(spelling(&name)))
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
mod duplicate_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::{Cursor, Write as _};

    /// A 3MF with a model and these two entries. `rename` patches the second name in the
    /// finished bytes, because the writer refuses to write one name twice.
    fn archive(first: &str, second: &str, rename: Option<&str>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["3D/a.model", first, second] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"x").unwrap();
        }
        let mut bytes = zip.finish().unwrap().into_inner();
        if let Some(to) = rename {
            assert_eq!(second.len(), to.len());
            let found: Vec<usize> = bytes
                .windows(second.len())
                .enumerate()
                .filter(|(_, window)| *window == second.as_bytes())
                .map(|(at, _)| at)
                .collect();
            assert_eq!(found.len(), 2);
            for at in found {
                for (byte, new) in bytes.iter_mut().skip(at).zip(to.bytes()) {
                    *byte = new;
                }
            }
        }
        bytes
    }

    #[test]
    fn two_entries_with_one_name_are_refused_however_it_is_written() {
        let plate = "Metadata/plate_1.gcode";
        for bytes in [
            archive(plate, "Metadata/plate_2.gcode", Some(plate)),
            archive(plate, "metadata/Plate_1.gcode", None),
            archive(plate, "Metadata\\plate_1.gcode", None),
            archive(plate, "Metadata//plate_1.gcode", None),
            archive(plate, "./Metadata/plate_1.gcode", None),
            archive(plate, "3D/../Metadata/plate_1.gcode", None),
        ] {
            let error = inspect_3mf(Cursor::new(bytes), 128).unwrap_err();
            assert!(error.contains("two zip entries"), "{error}");
        }
        let fine = archive(plate, "Metadata/plate_2.gcode", None);
        inspect_3mf(Cursor::new(fine), 128).unwrap();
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

#[cfg(test)]
mod turn_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn binary_files_wait_for_a_turn_to_unpack() {
        let all = UNPACKS.acquire_many(2).await.unwrap();
        let mut unpack = std::pin::pin!(binary_text(Bytes::from_static(b"GCDE")));
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, &mut unpack).await.is_err());
        // Other kinds of file do not wait.
        assert!(unpack_turn(ModelKind::Gcode).await.is_none());
        drop(all);
        assert!(unpack.await.is_err());
    }
}
