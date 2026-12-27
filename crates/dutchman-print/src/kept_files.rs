//! Optional private retention. No machine action takes the cache lock or waits for a copy.
use crate::backend::{Error, Options};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_FILE: u64 = 200 << 20;
const MAX_INDEX: u64 = 16 << 20;
const MAX_ITEMS: usize = 10_000;
const STORAGE: &str = "Cannot use kept files. Check free space, permissions and kept-files/index.json in the private data folder. Printer controls are unaffected.";
pub const NOT_KEPT: &str = "File not kept. Choose the original file and prepare it again.";
pub const MISSING: &str = "Kept file is missing. Choose the original file and prepare it again.";
pub const DAMAGED: &str =
    "Kept file is damaged or its hash changed. Choose the original file and prepare it again.";
pub const REMOVED: &str = "File removed for space. Choose the original file and prepare it again.";
pub const REMOVED_BY_USER: &str =
    "Kept file removed by request. Choose the original file and prepare it again.";
pub const PRINTER_GONE: &str =
    "Printer no longer configured. Choose a configured printer with --printer.";

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub keep_files_gb: u32,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Index {
    recipes: BTreeMap<String, Recipe>,
    files: BTreeMap<String, File>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Recipe {
    pub printer: String,
    pub options: Options,
    pub(crate) input: PathBuf,
    pub(crate) hash: String,
    pub(crate) ending: String,
    snapshot: Snapshot,
    #[serde(default)]
    started: bool,
    /// When the job was prepared, to forget the oldest first.
    #[serde(default)]
    prepared: u64,
}
#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
struct Snapshot {
    printer: String,
    nozzle: String,
    presets: String,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct File {
    pub hash: String,
    pub size: u64,
    pub last_use: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed_for_space: bool,
}
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    config: Arc<crate::config::Config>,
    copying: Arc<tokio::sync::Semaphore>,
    serial: Arc<std::sync::Mutex<()>>,
}
fn error() -> Error {
    Error::Refused(STORAGE.into())
}
fn refused(text: &str) -> Error {
    Error::Refused(text.into())
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
/// Forgets the oldest preparations when the list is full: first those that never started.
fn make_room(index: &mut Index, wanted: usize) {
    let over = (index.recipes.len().saturating_add(wanted)).saturating_sub(MAX_ITEMS);
    if over == 0 {
        return;
    }
    let mut oldest: Vec<_> = index
        .recipes
        .iter()
        .map(|(id, r)| (r.started, r.prepared, id.clone()))
        .collect();
    oldest.sort();
    for (_, _, id) in oldest.into_iter().take(over) {
        index.recipes.remove(&id);
    }
}
fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}
fn snapshot(config: &crate::config::Config, printer: &str) -> Option<Snapshot> {
    let p = config.printers.iter().find(|p| p.id == printer)?;
    let slicer = config.slicer_for(p).ok().map(|s| {
        format!(
            "{} {:?} {:?} {:?} {:?}",
            s.kind, s.path, s.datadir, s.definition, s.settings
        )
    });
    let endpoint = p
        .url
        .as_deref()
        .and_then(|url| url.parse::<axum::http::Uri>().ok())
        .map(|uri| {
            format!(
                "{:?} {:?} {:?}",
                uri.scheme_str(),
                uri.host(),
                uri.port_u16()
            )
        });
    Some(Snapshot {
        printer: crate::safety::hash(
            format!(
                "{:?} {} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                p.kind,
                p.model,
                p.build_volume,
                p.build_volume_origin,
                p.setup,
                endpoint,
                p.host,
                p.serial,
                p.slug,
                p.mainboard_id,
                p.storage,
                p.sliced_for,
                (&config.backend.kind, config.backend.slice)
            )
            .as_bytes(),
        ),
        nozzle: format!("{:?} {:?}", p.nozzle_diameter, p.nozzle_type),
        presets: crate::safety::hash(
            format!(
                "{:?} {:?} {:?} {:?}",
                p.printer_profile, p.print_profile, p.filament_profile, slicer
            )
            .as_bytes(),
        ),
    })
}
fn validate_index(index: &Index) -> Result<(), Error> {
    if index.recipes.len() > MAX_ITEMS
        || index.files.len() > MAX_ITEMS
        || index.recipes.iter().any(|(id, r)| {
            crate::validate_job_id(id).is_err()
                || !valid_hash(&r.hash)
                || !matches!(r.ending.as_str(), "3mf" | "stl" | "gcode" | "bgcode")
        })
        || index
            .files
            .iter()
            .any(|(hash, f)| !valid_hash(hash) || hash != &f.hash || f.size > MAX_FILE)
    {
        return Err(error());
    }
    Ok(())
}
/// Read-only validation used by doctor; no cache recovery or lock acquisition.
pub(crate) fn valid_saved(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_INDEX
        && serde_json::from_slice::<Index>(bytes).is_ok_and(|index| validate_index(&index).is_ok())
}
impl Store {
    pub fn new(data: &Path, config: crate::config::Config) -> Self {
        Self {
            root: data.join("kept-files"),
            config: Arc::new(config),
            copying: Arc::new(tokio::sync::Semaphore::new(16)),
            serial: Arc::default(),
        }
    }
    /// Used at orderly shutdown, outside machine dispatch. Interrupted copies recover later.
    pub async fn flush(&self) {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.copying.acquire_many(16),
        )
        .await;
    }
    pub fn enabled(&self) -> bool {
        self.config.history.keep_files_gb != 0
    }
    fn capacity(&self) -> u64 {
        u64::from(self.config.history.keep_files_gb) * 1_000_000_000
    }
    fn access<T>(
        &self,
        write: bool,
        work: impl FnOnce(&mut Index) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let _serial = self.serial.lock().map_err(|_| error())?;
        // A damaged cache never participates in service initialization or machine controls.
        if !self.root.exists() {
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(&self.root).map_err(|_| error())?;
        }
        if !self.root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(error());
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            options.share_mode(0);
        }
        let lock = self.root.join("lock");
        if lock.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(error());
        }
        let _lock = options.open(lock).map_err(|_| error())?;
        #[cfg(unix)]
        {
            // The command line and the service can meet here. Each holds the lock only briefly.
            let began = std::time::Instant::now();
            while rustix::fs::flock(&_lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                .is_err()
            {
                if began.elapsed() > std::time::Duration::from_secs(5) {
                    return Err(error());
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        let path = self.root.join("index.json");
        if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(error());
        }
        let mut index = match std::fs::File::open(&path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_INDEX + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| error())?;
                if bytes.len() as u64 > MAX_INDEX {
                    return Err(error());
                }
                serde_json::from_slice::<Index>(&bytes).map_err(|_| error())?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(_) => return Err(error()),
        };
        validate_index(&index)?;
        let result = work(&mut index)?;
        if !write {
            return Ok(result);
        }
        if path
            .with_extension("new")
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file())
        {
            return Err(error());
        }
        let bytes = serde_json::to_vec(&index).map_err(|_| error())?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err(error());
        }
        // Atomic private replacement, including a directory sync on Unix.
        crate::safety::replace_file(&path, &bytes, &std::sync::atomic::AtomicBool::new(false))
            .map_err(|_| error())?;
        Ok(result)
    }
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(Store) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        let permit = tokio::time::timeout(std::time::Duration::from_secs(2), READS.acquire())
            .await
            .map_err(|_| error())?
            .map_err(|_| error())?;
        let store = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(store)
        })
        .await;
        result.map_err(|_| error())?
    }
    pub async fn remember(
        &self,
        id: &str,
        input: &Path,
        printer: &str,
        options: Options,
        hash: String,
    ) {
        if !self.enabled() {
            return;
        }
        let Some(snapshot) = snapshot(&self.config, printer) else {
            return;
        };
        let Some(model) = crate::upload::ModelKind::from_name(input) else {
            return;
        };
        let recipe = Recipe {
            printer: printer.into(),
            options,
            input: input.into(),
            hash,
            ending: model.file_name().rsplit('.').next().unwrap_or("3mf").into(),
            snapshot,
            started: false,
            prepared: now(),
        };
        let id = id.to_owned();
        let _ = self
            .run(move |s| {
                s.access(true, |index| {
                    make_room(index, 1);
                    index.recipes.insert(id, recipe);
                    Ok(())
                })
            })
            .await;
    }
    /// Schedules bounded work only. In particular, does not open a cache file here.
    pub fn started(&self, id: &str) {
        if !self.enabled() {
            return;
        }
        let Ok(permit) = self.copying.clone().try_acquire_owned() else {
            return;
        };
        let store = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let _permit = permit;
            if store.run(move |s| s.keep(&id)).await.is_err() {
                log_line!("Cannot keep the input for printing again. Check private storage and available space; printer controls are unaffected.");
            }
        });
    }
    fn keep(&self, id: &str) -> Result<(), Error> {
        let recipe = self.access(true, |index| {
            let recipe = index.recipes.get_mut(id).ok_or_else(error)?;
            recipe.started = true;
            Ok(recipe.clone())
        })?;
        self.access(true, |index| {
            let path = self.root.join(&recipe.hash);
            let size = checked_copy(&recipe.input, &path, &recipe.hash)?;
            if index.files.len() >= MAX_ITEMS && !index.files.contains_key(&recipe.hash) {
                return Err(error());
            }
            index.files.insert(
                recipe.hash.clone(),
                File {
                    hash: recipe.hash.clone(),
                    size,
                    last_use: now(),
                    removed: false,
                    removed_for_space: false,
                },
            );
            self.evict(index, self.capacity())
        })
    }
    fn evict(&self, index: &mut Index, capacity: u64) -> Result<(), Error> {
        let mut total: u64 = index
            .files
            .values()
            .filter(|f| !f.removed)
            .map(|f| f.size)
            .sum();
        let mut oldest: Vec<_> = index
            .files
            .values()
            .filter(|f| !f.removed)
            .map(|f| (f.last_use, f.hash.clone()))
            .collect();
        oldest.sort();
        for (_, hash) in oldest {
            if total <= capacity {
                break;
            }
            // All preparations own independent job inputs. The cache is held only while
            // materializing a new input, under this same transaction lock.
            if let Some(file) = index.files.get_mut(&hash) {
                match std::fs::remove_file(self.root.join(&hash)) {
                    Ok(()) => (),
                    // Someone deleted it already.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return Err(error()),
                }
                total = total.saturating_sub(file.size);
                file.removed = true;
                file.removed_for_space = true;
            }
        }
        Ok(())
    }
    pub async fn list(&self) -> Result<Vec<File>, Error> {
        self.run(|s| {
            s.access(false, |index| {
                Ok(index
                    .files
                    .values()
                    .filter(|f| !f.removed)
                    .cloned()
                    .collect())
            })
        })
        .await
    }
    pub async fn remove(&self, hash: Option<String>) -> Result<(), Error> {
        if hash.as_ref().is_some_and(|h| !valid_hash(h)) {
            return Err(refused(
                "Use a kept file's 64-character lowercase hash, or --all.",
            ));
        }
        self.run(move |s| {
            s.access(true, |index| {
                for file in index
                    .files
                    .values_mut()
                    .filter(|f| !f.removed && hash.as_ref().is_none_or(|h| h == &f.hash))
                {
                    match std::fs::remove_file(s.root.join(&file.hash)) {
                        Ok(()) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                        Err(_) => return Err(error()),
                    }
                    file.removed = true;
                    file.removed_for_space = false;
                }
                Ok(())
            })
        })
        .await
    }
    pub async fn materialize(
        &self,
        id: String,
        printer: Option<String>,
        dir: PathBuf,
    ) -> Result<(Recipe, PathBuf, String), Error> {
        self.run(move |s| s.access(true, |index| {
            let recipe = index.recipes.get(&id).filter(|r| r.started).cloned().ok_or_else(|| refused(NOT_KEPT))?;
            let selected = printer.clone().unwrap_or_else(|| recipe.printer.clone());
            if recipe.options.slot_map.is_some() && selected != recipe.printer {
                return Err(refused(crate::slots::start::OTHER_PRINTER));
            }
            let current = snapshot(&s.config, &selected).ok_or_else(|| refused(PRINTER_GONE))?;
            let file = index.files.get_mut(&recipe.hash).ok_or_else(|| refused(NOT_KEPT))?;
            if file.removed { return Err(refused(if file.removed_for_space { REMOVED } else { REMOVED_BY_USER })); }
            let input = dir.join(format!("input.{}", recipe.ending));
            checked_copy(&s.root.join(&recipe.hash), &input, &recipe.hash)?;
            file.last_use = now();
            let mut changes = Vec::new();
            if selected != recipe.printer || current.printer != recipe.snapshot.printer { changes.push("printer configuration"); }
            if current.nozzle != recipe.snapshot.nozzle { changes.push("nozzle configuration"); }
            if current.presets != recipe.snapshot.presets { changes.push("slicer or presets"); }
            let note = if changes.is_empty() { "Repeated from history. Review this new job before starting.".into() } else { format!("Changed since the original preparation: {}. Review this new job before starting.", changes.join(", ")) };
            let mut recipe = recipe;
            recipe.printer = selected;
            Ok((recipe, input, note))
        })).await
    }
    pub async fn copy_recipes(&self, source: &str, ids: &[String]) {
        if !self.enabled() {
            return;
        }
        let source = source.to_owned();
        let ids = ids.to_vec();
        let _ = self
            .run(move |s| {
                s.access(true, |index| {
                    let recipe = index.recipes.get(&source).cloned().ok_or_else(error)?;
                    make_room(index, ids.len());
                    for id in ids {
                        index.recipes.insert(id, recipe.clone());
                    }
                    Ok(())
                })
            })
            .await;
    }
    /// A restart can retry an interrupted copy; publication is always hash checked and atomic.
    pub fn recover(&self) {
        if !self.enabled() {
            return;
        }
        let store = self.clone();
        tokio::spawn(async move {
            let ids = store
                .run(|s| {
                    s.access(false, |index| {
                        Ok(index
                            .recipes
                            .iter()
                            .filter(|(_, r)| r.started && !index.files.contains_key(&r.hash))
                            .map(|(id, _)| id.clone())
                            .take(16)
                            .collect::<Vec<_>>())
                    })
                })
                .await;
            if let Ok(ids) = ids {
                for id in ids {
                    store.started(&id);
                }
            }
        });
    }
    pub async fn reports(&self, records: Vec<crate::history::Record>) -> Vec<History> {
        let fallback = records.clone();
        self.run(move |s| {
            s.access(false, |index| {
                // The history is read often, so this only looks at the files' sizes. The content
                // is checked when a file is used.
                let mut checked = BTreeMap::new();
                Ok(records
                    .into_iter()
                    .map(|record| {
                        let recipe = record
                            .job_id
                            .as_ref()
                            .and_then(|id| index.recipes.get(id))
                            .filter(|r| r.started);
                        let reason =
                            match recipe {
                                None => Some(NOT_KEPT),
                                Some(r) if snapshot(&s.config, &r.printer).is_none() => {
                                    Some(PRINTER_GONE)
                                }
                                Some(r) => *checked.entry(r.hash.clone()).or_insert_with(|| {
                                    match index.files.get(&r.hash) {
                                        None => Some(NOT_KEPT),
                                        Some(f) if f.removed => Some(if f.removed_for_space {
                                            REMOVED
                                        } else {
                                            REMOVED_BY_USER
                                        }),
                                        Some(f) => match s.root.join(&r.hash).symlink_metadata() {
                                            Ok(m) if m.is_file() && m.len() == f.size => None,
                                            Ok(m) if m.is_file() => Some(DAMAGED),
                                            _ => Some(MISSING),
                                        },
                                    }
                                }),
                            };
                        History {
                            result: None,
                            can_repeat: Some(reason.is_none()),
                            repeat_reason: reason.map(str::to_owned),
                            record,
                        }
                    })
                    .collect())
            })
        })
        .await
        .unwrap_or_else(|_| {
            fallback
                .into_iter()
                .map(|record| History {
                    result: None,
                    record,
                    can_repeat: Some(false),
                    repeat_reason: Some(STORAGE.into()),
                })
                .collect()
        })
    }
}
#[derive(Serialize)]
pub struct History {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<crate::results::Answer>,
    #[serde(flatten)]
    pub record: crate::history::Record,
    /// Left out while no files are kept, so the history stays as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_repeat: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_reason: Option<String>,
}
pub(crate) fn add_note(job: &mut crate::backend::Job, note: &str) {
    job.estimate.note = Some(match job.estimate.note.take() {
        Some(old) => format!("{old} {note}"),
        None => note.to_owned(),
    });
}
fn verify(path: &Path, hash: &str) -> Result<u64, Error> {
    transfer(path, None, hash)
}
fn transfer(
    source: &Path,
    target: Option<&mut dyn std::io::Write>,
    expected: &str,
) -> Result<u64, Error> {
    if !source.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(refused(MISSING));
    }
    let mut source = std::fs::File::open(source)
        .map_err(|_| refused(MISSING))?
        .take(MAX_FILE + 1);
    let mut target = target;
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 65536];
    let began = std::time::Instant::now();
    loop {
        if began.elapsed() > std::time::Duration::from_secs(10) {
            return Err(error());
        }
        let count = source.read(&mut buffer).map_err(|_| error())?;
        if count == 0 {
            break;
        }
        size = size.saturating_add(count as u64);
        if size > MAX_FILE {
            return Err(refused(DAMAGED));
        }
        let chunk = buffer.get(..count).ok_or_else(error)?;
        digest.update(chunk);
        if let Some(target) = target.as_mut() {
            target.write_all(chunk).map_err(|_| error())?;
        }
    }
    let hash: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if hash != expected {
        return Err(refused(DAMAGED));
    }
    Ok(size)
}
fn checked_copy(source: &Path, target: &Path, hash: &str) -> Result<u64, Error> {
    // One transaction owns this staging name. A leftover from a crash is never read.
    let pending = target.with_extension("partial");
    if pending.exists() {
        std::fs::remove_file(&pending).map_err(|_| error())?;
    }
    let mut output = private_file(&pending).map_err(|_| error())?;
    let result = transfer(source, Some(&mut output), hash).and_then(|size| {
        output.sync_all().map_err(|_| error())?;
        Ok(size)
    });
    drop(output);
    match result {
        Ok(size) => {
            // A duplicate content object needs no replacement (portable on Windows).
            if target.exists() && verify(target, hash).is_ok() {
                std::fs::remove_file(&pending).map_err(|_| error())?;
            } else {
                if target.exists() {
                    std::fs::remove_file(target).map_err(|_| error())?;
                }
                std::fs::rename(&pending, target).map_err(|_| error())?;
                #[cfg(unix)]
                if let Some(parent) = target.parent() {
                    std::fs::File::open(parent)
                        .and_then(|f| f.sync_all())
                        .map_err(|_| error())?;
                }
            }
            Ok(size)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&pending);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> crate::config::Config {
        toml::from_str("[backend]\nkind='simulated'\n[history]\nkeep_files_gb=5\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n[[printers]]\nid='second'\nname='Second'\nmodel='Example'\n").unwrap()
    }
    async fn recipe(store: &Store, data: &Path, id: &str, bytes: &[u8]) -> PathBuf {
        let dir = data.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("input.gcode");
        std::fs::write(&path, bytes).unwrap();
        store
            .remember(
                id,
                &path,
                "demo",
                Options::default(),
                crate::safety::hash(bytes),
            )
            .await;
        path
    }
    fn repeat_dir(data: &Path) -> PathBuf {
        let dir = data.join(crate::new_job_id().unwrap());
        std::fs::create_dir(&dir).unwrap();
        dir
    }
    #[tokio::test]
    async fn kept_files_deduplicate_and_verify_missing_damaged_and_evicted_content() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let bytes = b"G1 X1\n";
        recipe(&store, data.path(), &a, bytes).await;
        recipe(&store, data.path(), &b, bytes).await;
        store.keep(&a).unwrap();
        store.keep(&b).unwrap();
        assert_eq!(store.list().await.unwrap().len(), 1);
        let hash = crate::safety::hash(bytes);
        std::fs::write(store.root.join(&hash), b"G1 X2\n").unwrap();
        assert!(
            matches!(store.materialize(a.clone(), None, repeat_dir(data.path())).await, Err(Error::Refused(s)) if s == DAMAGED)
        );
        std::fs::remove_file(store.root.join(&hash)).unwrap();
        assert!(
            matches!(store.materialize(a.clone(), None, repeat_dir(data.path())).await, Err(Error::Refused(s)) if s == MISSING)
        );
        store.keep(&a).unwrap();
        store.access(true, |index| store.evict(index, 0)).unwrap();
        assert!(
            matches!(store.materialize(a, None, repeat_dir(data.path())).await, Err(Error::Refused(s)) if s == REMOVED)
        );
    }
    #[tokio::test]
    async fn kept_files_full_list_forgets_the_oldest_job_that_never_started() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let first = "a".repeat(32);
        recipe(&store, data.path(), &first, b"G1 X1\n").await;
        store
            .access(true, |index| {
                let mut printed = index.recipes.remove(&first).unwrap();
                printed.prepared = 1;
                let mut waiting = printed.clone();
                printed.started = true;
                index.recipes.insert(first.clone(), printed);
                for number in 1..MAX_ITEMS {
                    waiting.prepared = number as u64 + 1;
                    index
                        .recipes
                        .insert(format!("{number:032x}"), waiting.clone());
                }
                Ok(())
            })
            .unwrap();
        let new = "b".repeat(32);
        recipe(&store, data.path(), &new, b"G1 X1\n").await;
        store
            .access(false, |index| {
                assert_eq!(index.recipes.len(), MAX_ITEMS);
                assert!(index.recipes.contains_key(&first));
                assert!(index.recipes.contains_key(&new));
                assert!(!index.recipes.contains_key(&format!("{:032x}", 1)));
                assert!(index.recipes.contains_key(&format!("{:032x}", 2)));
                Ok(())
            })
            .unwrap();
    }
    #[tokio::test]
    async fn kept_files_deleted_by_hand_still_make_room() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let id = "a".repeat(32);
        let bytes = b"G1 X1\n";
        recipe(&store, data.path(), &id, bytes).await;
        store.keep(&id).unwrap();
        std::fs::remove_file(store.root.join(crate::safety::hash(bytes))).unwrap();
        store.access(true, |index| store.evict(index, 0)).unwrap();
        assert!(store.list().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn kept_files_limit_never_removes_materialized_job_inputs() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let id = "a".repeat(32);
        let bytes = b"G1 X1\n";
        let original = recipe(&store, data.path(), &id, bytes).await;
        store.keep(&id).unwrap();
        let (_, queued, _) = store
            .materialize(id, None, repeat_dir(data.path()))
            .await
            .unwrap();
        store.access(true, |index| store.evict(index, 0)).unwrap();
        assert_eq!(std::fs::read(queued).unwrap(), bytes);
        assert_eq!(std::fs::read(original).unwrap(), bytes);
        assert!(store.list().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn kept_files_changed_config_and_removed_printer_need_new_review() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let id = "a".repeat(32);
        recipe(&store, data.path(), &id, b"G1 X1\n").await;
        store.keep(&id).unwrap();
        let mut changed = config();
        changed.printers[0].model = "Changed".into();
        changed.printers[0].nozzle_diameter = Some(0.6);
        changed.printers[0].print_profile = Some("Fine".into());
        let changed = Store::new(data.path(), changed);
        let (_, _, note) = changed
            .materialize(id.clone(), None, repeat_dir(data.path()))
            .await
            .unwrap();
        for text in [
            "printer configuration",
            "nozzle configuration",
            "slicer or presets",
        ] {
            assert!(note.contains(text), "{note}");
        }
        let mut removed = config();
        removed.printers.remove(0);
        let removed = Store::new(data.path(), removed);
        assert!(
            matches!(removed.materialize(id.clone(), None, repeat_dir(data.path())).await, Err(Error::Refused(s)) if s == PRINTER_GONE)
        );
        let (recipe, _, note) = removed
            .materialize(id, Some("second".into()), repeat_dir(data.path()))
            .await
            .unwrap();
        assert_eq!(recipe.printer, "second");
        assert!(note.contains("printer configuration"));
    }
    #[tokio::test]
    async fn kept_files_restart_mid_copy_discards_partial_bytes_and_checks_hash() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let id = "a".repeat(32);
        let bytes = b"G1 X1\n";
        recipe(&store, data.path(), &id, bytes).await;
        store
            .access(true, |index| {
                index.recipes.get_mut(&id).unwrap().started = true;
                Ok(())
            })
            .unwrap();
        let hash = crate::safety::hash(bytes);
        std::fs::write(
            store.root.join(&hash).with_extension("partial"),
            b"incomplete",
        )
        .unwrap();
        drop(store);
        let restarted = Store::new(data.path(), config());
        restarted.recover();
        // Yield to recovery scheduling, then drain the queued copy.
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if restarted.root.join(&hash).is_file() {
                break;
            }
        }
        restarted.flush().await;
        assert_eq!(std::fs::read(restarted.root.join(hash)).unwrap(), bytes);
    }
    #[tokio::test]
    async fn kept_files_copy_write_failure_is_recoverable_and_unknown_fields_are_ignored() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path(), config());
        let id = "a".repeat(32);
        let bytes = b"G1 X1\n";
        recipe(&store, data.path(), &id, bytes).await;
        // A failed destination write exercises the same propagation as ENOSPC, without filling a disk.
        let pending = store
            .root
            .join(crate::safety::hash(bytes))
            .with_extension("partial");
        std::fs::create_dir(&pending).unwrap();
        assert!(store.keep(&id).is_err());
        assert!(store.list().await.unwrap().is_empty());
        std::fs::remove_dir(pending).unwrap();
        let path = store.root.join("index.json");
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["future_field"] = true.into();
        std::fs::write(&path, json.to_string()).unwrap();
        store.keep(&id).unwrap();
        assert_eq!(store.list().await.unwrap().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(store.root.join(crate::safety::hash(bytes)))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&store.root).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }
    #[tokio::test]
    async fn kept_files_disabled_and_corrupt_index_do_not_initialize_the_service() {
        let data = tempfile::tempdir().unwrap();
        let mut config = config();
        config.history.keep_files_gb = 0;
        let store = Store::new(data.path(), config);
        let id = "a".repeat(32);
        recipe(&store, data.path(), &id, b"G1 X1\n").await;
        store.started(&id);
        store.recover();
        assert!(!store.root.exists());
        std::fs::create_dir(&store.root).unwrap();
        std::fs::write(store.root.join("index.json"), b"damaged").unwrap();
        assert!(store.list().await.is_err());
        assert!(store
            .materialize(id, None, repeat_dir(data.path()))
            .await
            .is_err());
    }
}

#[cfg(test)]
mod full_disk_tests {
    use super::*;
    struct Full;
    impl std::io::Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn kept_files_disk_full_is_a_plain_copy_error_and_preserves_the_source() {
        let data = tempfile::tempdir().unwrap();
        let source = data.path().join("input.gcode");
        let bytes = b"G1 X1\n";
        std::fs::write(&source, bytes).unwrap();
        let error = transfer(&source, Some(&mut Full), &crate::safety::hash(bytes)).unwrap_err();
        assert!(error.to_string().contains("free space"));
        assert_eq!(std::fs::read(source).unwrap(), bytes);
    }
}

#[cfg(test)]
mod control_tests {
    use super::*;
    use crate::backend::Backend as _;
    #[tokio::test]
    async fn kept_files_stalled_copy_never_holds_start_stop_or_cancel() {
        for action in ["stop", "cancel"] {
            let data = tempfile::tempdir().unwrap();
            let config: crate::config::Config = toml::from_str("[backend]\nkind='simulated'\n[history]\nkeep_files_gb=5\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n").unwrap();
            let store = Store::new(data.path(), config.clone());
            let backend = Arc::new(
                crate::simulated::Simulated::new(
                    config,
                    Arc::new(crate::simulated::SystemClock::default()),
                )
                .unwrap(),
            );
            let safety = crate::safety::Safety::new(backend)
                .with_history(data.path().into())
                .with_kept_files(store.clone());
            let id = crate::new_job_id().unwrap();
            let dir = data.path().join(&id);
            std::fs::create_dir(&dir).unwrap();
            let input = dir.join("input.3mf");
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&input).unwrap());
            zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<model/>").unwrap();
            zip.finish().unwrap();
            safety
                .prepare(&id, &input, "demo", Options::default())
                .await
                .unwrap();
            safety.clear("demo").await.unwrap();
            let (ready_send, ready) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let held = store.clone();
            let thread = std::thread::spawn(move || {
                let _guard = held.serial.lock().unwrap();
                ready_send.send(()).unwrap();
                let _ = released.recv_timeout(std::time::Duration::from_secs(5));
            });
            ready
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap();
            let job = tokio::time::timeout(std::time::Duration::from_secs(1), safety.start(&id))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(job.state, crate::backend::JobState::Printing);
            if action == "stop" {
                let live = safety.printer("demo").await.unwrap();
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    safety.stop(
                        "demo",
                        live.job_id.as_deref().unwrap(),
                        live.job_name.as_deref().unwrap_or_default(),
                        live.job_path.as_deref(),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(result.state, crate::backend::PrinterState::Idle);
            } else {
                let result =
                    tokio::time::timeout(std::time::Duration::from_secs(1), safety.cancel(&id))
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(result.state, crate::backend::JobState::Cancelled);
            }
            release.send(()).unwrap();
            thread.join().unwrap();
            safety.shutdown().await.unwrap();
        }
    }
}
