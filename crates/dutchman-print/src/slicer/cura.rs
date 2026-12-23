//! Identity of a CuraEngine setup. Cura has no preset names, so its definition and settings
//! files are what tells one setup from another.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::Config;

const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 64 << 20;
const READ_TIME: Duration = Duration::from_secs(10);

const UNREADABLE: &str = "Cannot read the Cura definition or settings files. Check slicer.definition and slicer.settings, then prepare and review again.";
const TOO_LARGE: &str = "The Cura definition and settings files exceed 256 files or 64 MiB with their inherited definitions. Use smaller files, then prepare and review again.";

/// The configured engine, definition and ordered settings, without reading them.
/// `None` for slicers that use preset names.
pub(crate) fn setup(config: &Config) -> Option<String> {
    if config.kind != "cura" {
        return None;
    }
    let mut digest = Sha256::new();
    let engine = config.path.iter().map(|path| ("engine", path));
    let definition = config.definition.iter().map(|path| ("definition", path));
    let settings = config.settings.iter().map(|path| ("settings", path));
    for (role, path) in engine.chain(definition).chain(settings) {
        part(&mut digest, role.as_bytes());
        part(&mut digest, path.as_os_str().as_encoded_bytes());
    }
    Some(hex(digest))
}

/// `setup` together with the content of every file it uses, including inherited definitions.
/// Reads run off the service's threads and are bounded, so they cannot hold up Stop.
pub(crate) async fn fingerprint(config: &Config) -> Result<String, String> {
    let config = config.clone();
    let search = std::env::var_os("CURA_ENGINE_SEARCH_PATH");
    let work = tokio::task::spawn_blocking(move || files(&config, search.as_deref()));
    match tokio::time::timeout(READ_TIME, work).await {
        Ok(Ok(result)) => result,
        _ => Err(UNREADABLE.into()),
    }
}

fn files(config: &Config, search: Option<&OsStr>) -> Result<String, String> {
    let mut digest = Sha256::new();
    part(&mut digest, setup(config).unwrap_or_default().as_bytes());
    let search: Vec<PathBuf> = search
        .map(|paths| std::env::split_paths(paths).collect())
        .unwrap_or_default();
    let mut queue: VecDeque<PathBuf> = config
        .definition
        .iter()
        .chain(&config.settings)
        .cloned()
        .collect();
    let mut inherited = HashSet::new();
    let mut left = MAX_BYTES;
    let mut count = 0usize;
    while let Some(path) = queue.pop_front() {
        count = count.saturating_add(1);
        if count > MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        let bytes = read(&path, left)?;
        left = left.saturating_sub(bytes.len() as u64);
        part(&mut digest, path.as_os_str().as_encoded_bytes());
        part(&mut digest, &bytes);
        // Every match counts, so the order in which the engine searches does not matter.
        for name in parents(&bytes) {
            for folder in path
                .parent()
                .into_iter()
                .chain(search.iter().map(PathBuf::as_path))
            {
                let file = folder.join(format!("{name}.def.json"));
                if inherited.len() < MAX_FILES && inherited.insert(file.clone()) && file.is_file() {
                    queue.push_back(file);
                } else if inherited.len() >= MAX_FILES {
                    return Err(TOO_LARGE.into());
                }
            }
        }
    }
    Ok(hex(digest))
}

/// Definitions that a definition file takes values from. The engine judges malformed files.
fn parents(bytes: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let trains = value
        .pointer("/metadata/machine_extruder_trains")
        .and_then(Value::as_object);
    value
        .get("inherits")
        .into_iter()
        .chain(trains.into_iter().flat_map(|trains| trains.values()))
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty() && name.len() <= 256)
        .map(String::from)
        .collect()
}

pub(super) enum FileState {
    Found,
    Absent,
    NotJson,
    TooLarge,
    /// Reading was refused, so its content is unknown.
    Unreadable,
}

/// The configured definition and settings files with their setting's name, in the order the
/// engine gets them. They share one size limit, as they do when a job is prepared.
pub(super) fn configured_files(config: &Config) -> Vec<(&'static str, &Path, FileState)> {
    let mut left = MAX_BYTES;
    let definition = config.definition.iter().map(|path| ("definition", path));
    let settings = config.settings.iter().map(|path| ("settings", path));
    definition
        .chain(settings)
        .map(|(key, path)| (key, path.as_path(), file_state(path, &mut left)))
        .collect()
}

fn file_state(path: &Path, left: &mut u64) -> FileState {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => (),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return FileState::Unreadable,
        _ => return FileState::Absent,
    }
    match read(path, *left) {
        Ok(bytes) => {
            *left = left.saturating_sub(bytes.len() as u64);
            if serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_ok() {
                FileState::Found
            } else {
                FileState::NotJson
            }
        }
        Err(message) if message == TOO_LARGE => FileState::TooLarge,
        Err(_) => FileState::Unreadable,
    }
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    // Checked before opening: opening a pipe would wait for a writer.
    if !path.is_file() {
        return Err(UNREADABLE.into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > limit {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

// A length before each part keeps neighbouring parts from running together.
fn part(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

fn hex(digest: Sha256) -> String {
    digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn config(dir: &Path) -> Config {
        for name in ["printer", "material", "quality"] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        Config {
            kind: "cura".into(),
            path: None,
            datadir: None,
            definition: Some(dir.join("printer")),
            settings: vec![dir.join("material"), dir.join("quality")],
            timeout_seconds: 1,
        }
    }

    #[test]
    fn setups_differ_by_engine_definition_settings_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let base = config(dir.path());
        let mut engine = base.clone();
        engine.path = Some("wrapper".into());
        let mut definition = base.clone();
        definition.definition = Some(dir.path().join("material"));
        let mut reversed = base.clone();
        reversed.settings.reverse();
        let mut fewer = base.clone();
        fewer.settings.pop();
        let mut moved = fewer.clone();
        moved.definition = None;
        moved.settings = vec![dir.path().join("printer"), dir.path().join("material")];
        let all = [base.clone(), engine, definition, reversed, fewer, moved];
        let setups: HashSet<_> = all.iter().map(|c| setup(c).unwrap()).collect();
        assert_eq!(setups.len(), all.len());
        let prints: HashSet<_> = all.iter().map(|c| files(c, None).unwrap()).collect();
        assert_eq!(prints.len(), all.len());
        assert_eq!(setup(&base), setup(&base.clone()));
        let mut presets = base;
        presets.kind = "prusaslicer".into();
        assert_eq!(setup(&presets), None);
    }

    #[test]
    fn content_of_each_file_and_inherited_definition_counts() {
        let dir = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        std::fs::write(
            dir.path().join("printer"),
            r#"{"inherits":"base","metadata":{"machine_extruder_trains":{"0":"train"}}}"#,
        )
        .unwrap();
        let search = Some(shared.path().as_os_str());
        let mut seen = HashSet::from([files(&config, search).unwrap()]);
        for (path, text) in [
            (dir.path().join("material"), "{\"a\":1}"),
            (dir.path().join("quality"), "{\"a\":1}"),
            // A definition that inherits itself must end.
            (dir.path().join("base.def.json"), r#"{"inherits":"base"}"#),
            (dir.path().join("base.def.json"), r#"{"inherits":"root"}"#),
            (shared.path().join("root.def.json"), "{}"),
            (shared.path().join("root.def.json"), "{\"a\":1}"),
            (shared.path().join("train.def.json"), "{}"),
            (dir.path().join("printer"), "not JSON"),
        ] {
            std::fs::write(&path, text).unwrap();
            let print = files(&config, search).unwrap();
            assert_eq!(files(&config, search).unwrap(), print);
            assert!(seen.insert(print), "{}: {text}", path.display());
        }
    }

    #[test]
    fn configured_files_share_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        std::fs::File::create(dir.path().join("material"))
            .unwrap()
            .set_len(MAX_BYTES - 2)
            .unwrap();
        let states = configured_files(&config);
        assert!(matches!(
            states.as_slice(),
            [
                ("definition", _, FileState::Found),
                ("settings", _, FileState::NotJson),
                ("settings", _, FileState::TooLarge)
            ]
        ));
    }

    #[test]
    fn missing_and_oversized_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        std::fs::File::create(dir.path().join("quality"))
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert_eq!(files(&config, None).unwrap_err(), TOO_LARGE);
        std::fs::remove_file(dir.path().join("quality")).unwrap();
        assert_eq!(files(&config, None).unwrap_err(), UNREADABLE);
        std::fs::create_dir(dir.path().join("quality")).unwrap();
        assert_eq!(files(&config, None).unwrap_err(), UNREADABLE);
    }
}
