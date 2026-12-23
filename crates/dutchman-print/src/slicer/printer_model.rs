//! The printer model that one PrusaSlicer printer preset has, so that `init` can say which name
//! sliced files give the machine. Only the `printer_model` and `inherits` lines of printer
//! presets are read, and only `printer_model` leaves this module. Anything unclear gives no name.

use std::collections::BTreeMap;
use std::io::{BufReader, Read as _};
use std::path::Path;

use super::vendor;

/// How many presets one lookup may go through, so that templates cannot loop.
const STEPS: usize = 64;
const MAX_PARENTS: usize = 16;

/// The two lines of one preset that are read.
#[derive(Default)]
struct Preset {
    model: Option<String>,
    inherits: Vec<String>,
    /// A line or the whole section is there twice.
    unclear: bool,
}

impl Preset {
    fn read(&mut self, line: &str) {
        let Some((key, value)) = line.split_once('=') else {
            return;
        };
        match key.trim() {
            "printer_model" => {
                self.unclear |= self.model.replace(value.trim().to_owned()).is_some();
            }
            "inherits" => {
                self.unclear |= !self.inherits.is_empty();
                self.inherits = value
                    .split(';')
                    .map(|name| name.trim().trim_matches('"').trim())
                    .filter(|name| !name.is_empty())
                    .take(MAX_PARENTS + 1)
                    .map(str::to_owned)
                    .collect();
            }
            _ => (),
        }
    }
}

/// The model of the printer preset `name`: the user's own file if `own`, and every vendor
/// bundle's preset of that name. All of them must give the same plain name, and every bundle
/// must be readable, since any could hold such a preset.
pub(super) fn read(root: &Path, name: &str, own: bool) -> Option<String> {
    let mut models = Vec::new();
    if own {
        models.push(own_model(root, name)?);
    }
    let folder = root.join("vendor");
    let missing =
        std::fs::symlink_metadata(&folder).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let bundles = if missing {
        Vec::new()
    } else {
        vendor::bundles(&folder).ok()?
    };
    let mut total = 0u64;
    for path in bundles {
        let presets = bundle(&path, &mut total)?;
        if presets.contains_key(name) {
            models.push(resolve(&presets, name, &mut 0)??);
        }
    }
    let model = models.pop()?;
    let plain = !model.is_empty()
        && model.len() <= crate::sliced_model::NAME
        && crate::sliced_model::plain(&model) == model;
    (plain && models.iter().all(|other| *other == model)).then_some(model)
}

/// A preset the user saved: one flat file named after it.
fn own_model(root: &Path, name: &str) -> Option<String> {
    // The name must be a file name, never a path to somewhere else.
    if Path::new(name).file_name()?.to_str()? != name {
        return None;
    }
    let path = root.join("printer").join(format!("{name}.ini"));
    let (file, _) = vendor::open(&path, vendor::MAX_SETTINGS_BYTES).ok()?;
    let mut preset = Preset::default();
    let mut section = false;
    vendor::lines(
        BufReader::new(file.take(vendor::MAX_SETTINGS_BYTES)),
        |line| {
            section |= line.starts_with('[');
            if !section {
                preset.read(line);
            }
            Ok(())
        },
    )
    .ok()?;
    preset.model.filter(|_| !preset.unclear)
}

/// The printer presets and templates of one bundle.
fn bundle(path: &Path, total: &mut u64) -> Option<BTreeMap<String, Preset>> {
    let (file, length) = vendor::open(path, vendor::MAX_BUNDLE_BYTES).ok()?;
    *total = total.saturating_add(length);
    if *total > vendor::MAX_TOTAL_BYTES {
        return None;
    }
    let mut presets: BTreeMap<String, Preset> = BTreeMap::new();
    let mut current: Option<String> = None;
    vendor::lines(
        BufReader::new(file.take(vendor::MAX_BUNDLE_BYTES)),
        |line| {
            if line.starts_with('[') {
                current = vendor::section(line)
                    .and_then(|section| section.strip_prefix("printer:"))
                    .map(|name| name.trim().to_owned());
                if let Some(name) = &current {
                    if let Some(seen) = presets.get_mut(name) {
                        seen.unclear = true;
                    } else if presets.len() >= vendor::MAX_NAMES {
                        return Err("too many preset names".into());
                    } else {
                        presets.insert(name.clone(), Preset::default());
                    }
                }
            } else if let Some(preset) = current.as_ref().and_then(|name| presets.get_mut(name)) {
                preset.read(line);
            }
            Ok(())
        },
    )
    .ok()?;
    Some(presets)
}

/// The preset's own model, or the one its parents agree on. The outer `None` is "unclear",
/// the inner one "no model".
fn resolve(
    presets: &BTreeMap<String, Preset>,
    name: &str,
    steps: &mut usize,
) -> Option<Option<String>> {
    *steps = steps.saturating_add(1);
    let preset = presets.get(name)?;
    if *steps > STEPS || preset.unclear || preset.inherits.len() > MAX_PARENTS {
        return None;
    }
    if preset.model.is_some() {
        return Some(preset.model.clone());
    }
    let mut found: Option<String> = None;
    for parent in &preset.inherits {
        if let Some(model) = resolve(presets, parent, steps)? {
            if found.as_ref().is_some_and(|other| *other != model) {
                return None;
            }
            found = Some(model);
        }
    }
    Some(found)
}
