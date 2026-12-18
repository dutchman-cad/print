//! Bounded 3MF checks before job preparation.

use dutchman_serve::upload::{unzip, ZipLimits};
use std::fs::{self, File};
use std::path::Path;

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
