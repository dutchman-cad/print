//! Identity of a CuraEngine setup. Cura has no preset names, so its definition and settings
//! files are what tells one setup from another.

use std::collections::{HashMap, HashSet, VecDeque};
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
pub(super) const TOO_LARGE: &str = "The Cura definition and settings files exceed 256 files or 64 MiB with their inherited definitions. Use smaller files, then prepare and review again.";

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
    walk(config, &search_folders(search), &mut Vec::new())
}

fn search_folders(search: Option<&OsStr>) -> Vec<PathBuf> {
    search
        .map(|paths| std::env::split_paths(paths).collect())
        .unwrap_or_default()
}

/// Where the definitions that `path` names are looked for: beside it, then the search folders.
pub(super) fn folders<'a>(
    path: &'a Path,
    search: &'a [PathBuf],
) -> impl Iterator<Item = &'a Path> + 'a {
    path.parent()
        .into_iter()
        .chain(search.iter().map(PathBuf::as_path))
}

/// A configured or inherited file that preparation reads.
pub(super) struct Visit {
    pub path: PathBuf,
    /// The config setting that led here.
    pub setting: &'static str,
    /// Named in the config itself, not by another definition.
    pub configured: bool,
    /// False when it was read and is not JSON.
    pub json: bool,
    pub parents: Vec<Parent>,
}

/// A definition that a file takes values from.
pub(super) struct Parent {
    pub name: String,
    /// An extruder definition, not the one in `inherits`.
    pub extruder: bool,
    /// Every match, in the order of `folders`.
    pub files: Vec<PathBuf>,
    /// A folder could not be searched.
    pub hidden: bool,
}

/// Reads the configured files and everything they inherit. `visits` gets each file before it is
/// read, so after an error the last one is where it happened.
fn walk(config: &Config, search: &[PathBuf], visits: &mut Vec<Visit>) -> Result<String, String> {
    let mut digest = Sha256::new();
    part(&mut digest, setup(config).unwrap_or_default().as_bytes());
    let definition = config.definition.iter().map(|path| ("definition", path));
    let settings = config.settings.iter().map(|path| ("settings", path));
    let mut queue: VecDeque<(PathBuf, &'static str, bool)> = definition
        .chain(settings)
        .map(|(setting, path)| (path.clone(), setting, true))
        .collect();
    // Each place looked at, and whether a file is there; `None` when access was refused.
    let mut inherited: HashMap<PathBuf, Option<bool>> = HashMap::new();
    let mut left = MAX_BYTES;
    let mut count = 0usize;
    while let Some((path, setting, configured)) = queue.pop_front() {
        count = count.saturating_add(1);
        if count > MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        visits.push(Visit {
            path: path.clone(),
            setting,
            configured,
            json: true,
            parents: Vec::new(),
        });
        let bytes = read(&path, left)?;
        left = left.saturating_sub(bytes.len() as u64);
        part(&mut digest, path.as_os_str().as_encoded_bytes());
        part(&mut digest, &bytes);
        let names = parents(&bytes);
        let json = names.is_some();
        let mut found = Vec::new();
        let mut named = HashSet::new();
        // Every match counts, so the order in which the engine searches does not matter.
        for (name, extruder) in names.unwrap_or_default() {
            // A name given twice is reported once, but still meets the limit on places.
            if !named.insert(name.clone()) {
                if inherited.len() >= MAX_FILES {
                    return Err(TOO_LARGE.into());
                }
                continue;
            }
            let mut parent = Parent {
                name,
                extruder,
                files: Vec::new(),
                hidden: false,
            };
            for folder in folders(&path, search) {
                let file = folder.join(format!("{}.def.json", parent.name));
                let known = inherited.get(&file).copied();
                let there = known.unwrap_or_else(|| present(&file));
                let new = known.is_none() && inherited.len() < MAX_FILES;
                if new {
                    inherited.insert(file.clone(), there);
                }
                if new && there == Some(true) {
                    queue.push_back((file.clone(), setting, false));
                } else if inherited.len() >= MAX_FILES {
                    return Err(TOO_LARGE.into());
                }
                parent.hidden |= there.is_none();
                if there == Some(true) && !parent.files.contains(&file) {
                    parent.files.push(file);
                }
            }
            found.push(parent);
        }
        if let Some(visit) = visits.last_mut() {
            visit.json = json;
            visit.parents = found;
        }
    }
    Ok(hex(digest))
}

fn present(file: &Path) -> Option<bool> {
    match std::fs::metadata(file) {
        Ok(metadata) => Some(metadata.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => None,
        Err(_) => Some(false),
    }
}

/// Definitions that a definition file takes values from, as often as it names them, and whether
/// each is an extruder's. `None` for a file that is not JSON: the engine judges malformed files.
fn parents(bytes: &[u8]) -> Option<Vec<(String, bool)>> {
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    let trains = value
        .pointer("/metadata/machine_extruder_trains")
        .and_then(Value::as_object);
    Some(
        value
            .get("inherits")
            .into_iter()
            .map(|name| (name, false))
            .chain(
                trains
                    .into_iter()
                    .flat_map(|trains| trains.values())
                    .map(|name| (name, true)),
            )
            .filter_map(|(name, extruder)| Some((name.as_str()?, extruder)))
            .filter(|(name, _)| !name.is_empty() && name.len() <= 256)
            .map(|(name, extruder)| (name.to_owned(), extruder))
            .collect(),
    )
}

/// What preparation reads for these files, for a check that prepares nothing.
pub(super) struct Inherited {
    pub visits: Vec<Visit>,
    pub search: Vec<PathBuf>,
    /// Why preparation would refuse the last visit: `TooLarge` or `Unreadable`.
    pub stopped: Option<FileState>,
}

pub(super) fn inherited(config: &Config, search: Option<&OsStr>) -> Inherited {
    let search = search_folders(search);
    let mut visits = Vec::new();
    let stopped = match walk(config, &search, &mut visits) {
        Ok(_) => None,
        Err(message) if message == TOO_LARGE => Some(FileState::TooLarge),
        Err(_) => Some(FileState::Unreadable),
    };
    Inherited {
        visits,
        search,
        stopped,
    }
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
    fn the_check_reads_what_preparation_reads() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let link = |name: &str, parent: &str| {
            let text = format!("{{\"inherits\":\"{parent}\"}}");
            std::fs::write(dir.path().join(name), text).unwrap();
        };
        link("printer", "d0");
        // 255 definitions: the last one's own parent is the 256th place looked at.
        for i in 0..MAX_FILES - 1 {
            link(&format!("d{i}.def.json"), &format!("d{}", i + 1));
        }
        let mut fewer = config.clone();
        fewer.settings.clear();
        let read = inherited(&config, None);
        assert!(matches!(read.stopped, Some(FileState::TooLarge)));
        // The last definition's own parent takes up the last place, so it is refused.
        assert_eq!(files(&fewer, None).unwrap_err(), TOO_LARGE);
        std::fs::write(dir.path().join("d254.def.json"), "{}").unwrap();
        // The definition and 255 it inherits are 256 files; two settings more are too many.
        assert!(files(&fewer, None).is_ok());
        assert_eq!(files(&config, None).unwrap_err(), TOO_LARGE);
        let read = inherited(&fewer, None);
        assert!(read.stopped.is_none());
        assert_eq!(read.visits.len(), MAX_FILES);
    }

    #[test]
    fn a_name_given_twice_at_the_last_place_is_still_over_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let write = |path: PathBuf, text: String| std::fs::write(path, text).unwrap();
        write(dir.path().join("printer"), r#"{"inherits":"d0"}"#.into());
        // Each name is looked for beside its file and in the search folder: 127 names, 254 places.
        for i in 0..126 {
            let text = format!("{{\"inherits\":\"d{}\"}}", i + 1);
            write(dir.path().join(format!("d{i}.def.json")), text);
        }
        write(shared.path().join("last.def.json"), "{}".into());
        let search = Some(shared.path().as_os_str());
        let end = dir.path().join("d126.def.json");
        write(end.clone(), r#"{"inherits":"last"}"#.into());
        assert!(files(&config, search).is_ok());
        let twice = r#"{"inherits":"last","metadata":{"machine_extruder_trains":{"0":"last"}}}"#;
        write(end, twice.into());
        assert_eq!(files(&config, search).unwrap_err(), TOO_LARGE);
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
