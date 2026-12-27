//! Only literal Cura values are known here; evaluated expressions stay unknown.
use crate::slicer::{cura, vendor, Config};
use serde_json::Value;
use std::{collections::BTreeMap, io::Read as _, path::Path};

type Values = BTreeMap<String, Value>;
pub(super) fn read(config: &Config) -> Option<f64> {
    if config.settings.len() > 32 {
        return None;
    }
    let mut values = Values::new();
    let mut steps = 0;
    let mut bytes = 0;
    for path in config.definition.iter().chain(&config.settings) {
        values.extend(file(path, &mut steps, &mut bytes)?);
    }
    match values.get("adhesion_type")?.as_str()? {
        "none" | "skirt" => Some(0.),
        "brim" => {
            let lines = super::number(values.get("brim_line_count")?)?;
            let line_width = super::number(values.get("skirt_brim_line_width")?)?;
            let width = lines * line_width;
            (lines.fract() == 0. && width <= 1000.).then_some(width)
        }
        // A raft or an expression cannot be represented as a known brim.
        _ => None,
    }
}
fn file(path: &Path, steps: &mut usize, total: &mut u64) -> Option<Values> {
    *steps += 1;
    if *steps > 32 {
        return None;
    }
    let (file, size) = vendor::open(path, vendor::MAX_SETTINGS_BYTES).ok()?;
    *total = total.saturating_add(size);
    if *total > 64 << 20 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(vendor::MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > vendor::MAX_SETTINGS_BYTES {
        return None;
    }
    let json: Value = serde_json::from_slice(&bytes).ok()?;
    // Extruder settings can override global adhesion settings.
    if json.pointer("/metadata/machine_extruder_trains").is_some() {
        return None;
    }
    let mut values = Values::new();
    if let Some(parent) = json.get("inherits") {
        let parent = parent.as_str()?;
        if parent.len() > 256 || Path::new(parent).file_name()?.to_str()? != parent {
            return None;
        }
        let search = std::env::var_os("CURA_ENGINE_SEARCH_PATH");
        let search: Vec<_> = search
            .as_ref()
            .map(|s| std::env::split_paths(s).collect())
            .unwrap_or_default();
        if search.len() > 64 {
            return None;
        }
        let mut matches = cura::folders(path, &search)
            .map(|p| p.join(format!("{parent}.def.json")))
            .filter(|p| p.is_file());
        let parent = matches.next()?;
        if matches.any(|other| other != parent) {
            return None;
        }
        values.extend(self::file(&parent, steps, total)?);
    }
    for key in ["settings", "overrides"] {
        if let Some(settings) = json.get(key) {
            collect(settings, &mut values, &mut 0)?;
        }
    }
    Some(values)
}
fn collect(settings: &Value, values: &mut Values, count: &mut usize) -> Option<()> {
    for (key, setting) in settings.as_object()? {
        *count += 1;
        if *count > 20000 {
            return None;
        }
        if matches!(
            key.as_str(),
            "adhesion_type" | "brim_line_count" | "skirt_brim_line_width"
        ) {
            values.insert(
                key.clone(),
                setting
                    .get("value")
                    .or_else(|| setting.get("default_value"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        if let Some(children) = setting.get("children") {
            collect(children, values, count)?;
        }
    }
    Some(())
}
