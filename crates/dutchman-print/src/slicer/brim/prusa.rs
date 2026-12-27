//! Print INI files and vendor bundles, using the preset listing's file limits.
use crate::slicer::vendor;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Read as _};
use std::path::Path;

type Values = BTreeMap<String, String>;
#[derive(Clone, Default)]
struct Preset {
    values: Values,
    unclear: bool,
}
impl Preset {
    fn line(&mut self, line: &str) {
        let Some((key, value)) = line.split_once('=') else {
            return;
        };
        let key = key.trim();
        if matches!(key, "brim_width" | "brim_type" | "inherits") {
            self.unclear |= self
                .values
                .insert(key.into(), value.trim().into())
                .is_some();
        }
    }
}

fn own(root: &Path, name: &str, total: &mut u64) -> Option<Option<Preset>> {
    if Path::new(name).file_name()?.to_str()? != name {
        return None;
    }
    let path = root.join("print").join(format!("{name}.ini"));
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
        Ok(_) => (),
    }
    let (file, size) = vendor::open(&path, vendor::MAX_SETTINGS_BYTES).ok()?;
    *total = total.saturating_add(size);
    if *total > vendor::MAX_TOTAL_BYTES {
        return None;
    }
    let mut preset = Preset::default();
    vendor::lines(
        BufReader::new(file.take(vendor::MAX_SETTINGS_BYTES)),
        |line| {
            if line.starts_with('[') {
                return Err("section in a saved preset".into());
            }
            preset.line(line);
            Ok(())
        },
    )
    .ok()?;
    Some(Some(preset))
}

pub(super) fn read(root: &Path, name: &str) -> Option<f64> {
    let mut total = 0u64;
    let mut local = BTreeMap::new();
    let mut pending = vec![name.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if seen.contains(&name) {
            continue;
        }
        if seen.len() >= 64 {
            return None;
        }
        seen.insert(name.clone());
        if let Some(preset) = own(root, &name, &mut total)? {
            if let Some(parents) = preset.values.get("inherits") {
                for parent in parents
                    .split(';')
                    .map(|s| s.trim().trim_matches('"'))
                    .filter(|s| !s.is_empty())
                {
                    if pending.len() >= 64 {
                        return None;
                    }
                    pending.push(parent.to_owned());
                }
            }
            local.insert(name, preset);
        }
    }
    // Flat user presets and complete user inheritance need no vendor files.
    if let Some(values) = resolve(&local, name, &mut 0) {
        return width(&values);
    }
    let folder = root.join("vendor");
    let bundles = match std::fs::symlink_metadata(&folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        _ => vendor::bundles(&folder).ok()?,
    };
    let mut found = None;
    for path in bundles {
        let mut presets = bundle(&path, &mut total)?;
        let built_in = presets.contains_key(name);
        presets.extend(local.clone());
        if let Some(values) = resolve(&presets, name, &mut 0) {
            let width = width(&values)?;
            if found.is_some_and(|other| other != width) {
                return None;
            }
            found = Some(width);
        } else if built_in && !local.contains_key(name) {
            return None;
        }
    }
    found
}
fn bundle(path: &Path, total: &mut u64) -> Option<BTreeMap<String, Preset>> {
    let (file, length) = vendor::open(path, vendor::MAX_BUNDLE_BYTES).ok()?;
    *total = total.saturating_add(length);
    if *total > vendor::MAX_TOTAL_BYTES {
        return None;
    }
    let mut presets: BTreeMap<String, Preset> = BTreeMap::new();
    let mut current = None;
    vendor::lines(
        BufReader::new(file.take(vendor::MAX_BUNDLE_BYTES)),
        |line| {
            if line.starts_with('[') {
                current = vendor::section(line)
                    .and_then(|s| s.strip_prefix("print:"))
                    .map(str::to_owned);
                if let Some(name) = &current {
                    if let Some(preset) = presets.get_mut(name) {
                        preset.unclear = true;
                    } else if presets.len() >= vendor::MAX_NAMES {
                        return Err("too many presets".into());
                    } else {
                        presets.insert(name.clone(), Preset::default());
                    }
                }
            } else if let Some(preset) = current.as_ref().and_then(|name| presets.get_mut(name)) {
                preset.line(line);
            }
            Ok(())
        },
    )
    .ok()?;
    Some(presets)
}
fn resolve(presets: &BTreeMap<String, Preset>, name: &str, steps: &mut usize) -> Option<Values> {
    *steps = steps.saturating_add(1);
    if *steps > 64 {
        return None;
    }
    let preset = presets.get(name)?;
    if preset.unclear {
        return None;
    }
    let mut values = Values::new();
    if let Some(parents) = preset.values.get("inherits") {
        for parent in parents
            .split(';')
            .map(|s| s.trim().trim_matches('"'))
            .filter(|s| !s.is_empty())
        {
            // Conflicting parents are unclear; never guess inheritance precedence.
            for (key, value) in resolve(presets, parent, steps)? {
                if values.get(&key).is_some_and(|other| *other != value)
                    && !preset.values.contains_key(&key)
                {
                    return None;
                }
                values.insert(key, value);
            }
        }
    }
    values.extend(preset.values.clone());
    values.remove("inherits");
    Some(values)
}
fn width(values: &Values) -> Option<f64> {
    match values.get("brim_type").map(String::as_str) {
        Some("no_brim") => return Some(0.),
        None | Some("outer_only" | "inner_only" | "outer_and_inner") => (),
        _ => return None,
    }
    let width = values.get("brim_width")?.parse::<f64>().ok()?;
    (width.is_finite() && (0.0..=1000.0).contains(&width)).then_some(width)
}
