use super::{color, plain, Map, Slot};
use crate::backend::Estimate;
use serde_json::Value;
use std::io::Read;

fn same_color(a: &str, b: &str) -> bool {
    let opaque = |value: &str| value.len() == 9 && value.ends_with("FF");
    a == b || (opaque(a) && a.get(..7) == Some(b)) || (opaque(b) && b.get(..7) == Some(a))
}

#[derive(Default)]
struct Needs {
    material: Vec<Option<String>>,
    colors: Vec<Option<String>>,
}

fn list(value: Option<&Value>, clean: fn(&str) -> Option<String>) -> Vec<Option<String>> {
    value
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 64)
        .map(|a| a.iter().map(|v| v.as_str().and_then(clean)).collect())
        .unwrap_or_default()
}

fn requirements(bytes: &[u8]) -> Needs {
    if bytes.starts_with(b"PK") {
        let read = || -> Option<Needs> {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
            if zip.len() > 4096 {
                return None;
            }
            let file = zip.by_name("Metadata/project_settings.config").ok()?;
            if file.size() > 1 << 20 {
                return None;
            }
            let mut settings = Vec::new();
            file.take((1 << 20) + 1).read_to_end(&mut settings).ok()?;
            if settings.len() > 1 << 20 {
                return None;
            }
            let value: Value = serde_json::from_slice(&settings).ok()?;
            Some(Needs {
                material: list(value.get("filament_type"), plain),
                colors: list(
                    value
                        .get("filament_colour")
                        .or_else(|| value.get("filament_color")),
                    color,
                ),
            })
        };
        return read().unwrap_or_default();
    }
    let mut needs = Needs::default();
    // Read bounded header/footer comments, never commands or an unbounded line.
    let end = bytes.len().min(4 << 20);
    let start = bytes.len().saturating_sub(4 << 20).max(end);
    for region in [bytes.get(..end), bytes.get(start..)].into_iter().flatten() {
        for line in region
            .split(|b| *b == b'\n')
            .take(100_000)
            .filter(|line| line.len() <= 4096)
        {
            let Ok(line) = std::str::from_utf8(line) else {
                continue;
            };
            let Some(comment) = line.trim().strip_prefix(';') else {
                continue;
            };
            let Some((key, value)) = comment.trim().split_once('=') else {
                continue;
            };
            let parse = |clean: fn(&str) -> Option<String>| {
                let parts: Vec<_> = value.trim().split(';').take(65).collect();
                if parts.len() > 64 {
                    return Vec::new();
                }
                parts
                    .into_iter()
                    .map(|s| clean(s.trim().trim_matches('"')))
                    .collect()
            };
            match key.trim() {
                "filament_type" => needs.material = parse(plain),
                "filament_colour" | "filament_color" => needs.colors = parse(color),
                _ => {}
            }
        }
    }
    needs
}

pub(crate) fn append_review(
    estimate: &mut Estimate,
    bytes: &[u8],
    slots: &[Slot],
    explicit: &Map,
    job_map: Option<&str>,
) {
    let needs = requirements(bytes);
    if needs.material.is_empty() && slots.is_empty() && explicit.is_empty() && job_map.is_none() {
        return;
    }
    let mut text = String::from(" Filament slots review:");
    if let Some(map) = job_map {
        text.push_str(&format!(
            " Selected --slot-map {map} (job option; overrides ams_mapping)."
        ));
    } else if !explicit.is_empty() {
        text.push_str(&format!(
            " Using configured ams_mapping: {}.",
            pairs(explicit)
        ));
    } else {
        text.push_str(" No explicit slot mapping; existing external-spool behavior applies on Bambu for one filament.");
    }
    if slots.is_empty() {
        text.push_str(" Loaded filaments are not reported; inspect the printer.");
    }
    for slot in slots.iter().take(64).filter(|s| s.empty == Some(true)) {
        text.push_str(&format!(
            " Slot {} is empty; load it before printing if needed.",
            slot.slot
        ));
    }
    let mut suggestion = Map::new();
    if needs.material.is_empty() {
        text.push_str(" File filament requirements are not reported; compare the slicer's material and color with the printer.");
    }
    for (index, material) in needs.material.iter().enumerate() {
        let key = (index + 1).to_string();
        let color = needs.colors.get(index).and_then(Option::as_deref);
        text.push_str(&format!(
            " File filament {key}: {}, color {}.",
            material.as_deref().unwrap_or("not reported"),
            color.unwrap_or("not reported")
        ));
        let fits = |slot: &&Slot| {
            slot.empty != Some(true)
                && material
                    .as_deref()
                    .zip(slot.material.as_deref())
                    .is_some_and(|(need, have)| need.eq_ignore_ascii_case(have))
                && color.is_none_or(|need| {
                    slot.color
                        .as_deref()
                        .is_some_and(|have| same_color(need, have))
                })
        };
        let candidates: Vec<_> = slots.iter().take(64).filter(fits).collect();
        if let Some(selected) = explicit.get(&key) {
            if let Some(slot) = slots.iter().take(64).find(|slot| slot.slot == *selected) {
                if !fits(&slot) {
                    text.push_str(&format!(" Selected slot {selected} does not report a matching material and color; inspect it."));
                }
            } else {
                text.push_str(&format!(
                    " Selected slot {selected} is not reported; inspect it."
                ));
            }
            continue;
        }
        match candidates.as_slice() {
            [] if material.is_some() && !slots.is_empty() => text.push_str(&format!(" No reported slot matches filament {key}; load the needed material and check its color.")),
            [slot] if slot.slot < 16 && slot.unit.is_some() => {
                text.push_str(&format!(" Slot {} fits filament {key}.", slot.slot));
                suggestion.insert(key, slot.slot);
            }
            [slot] if slot.slot == 254 => text.push_str(&format!(" The external spool fits filament {key}; verify it on the printer.")),
            [slot] => text.push_str(&format!(" Tool {} fits filament {key}; tool mapping is not supported yet. Review the file's tool assignments.", slot.slot)),
            _ if candidates.len() > 1 => text.push_str(&format!(" Several slots fit filament {key} equally ({}); choose one explicitly.", candidates.iter().map(|s| s.slot.to_string()).collect::<Vec<_>>().join(", "))),
            _ => {}
        }
    }
    // Never complete or replace a person's explicit map with a guess.
    if explicit.is_empty() && !suggestion.is_empty() && suggestion.len() == needs.material.len() {
        text.push_str(&format!(" Suggested mapping only: --slot-map {} (or ams_mapping = {{ {} }} in this printer's config); prepare again with the chosen mapping. This suggestion is never applied automatically.", pairs(&suggestion), suggestion.iter().map(|(key, slot)| format!("\"{key}\" = {slot}")).collect::<Vec<_>>().join(", ")));
    }
    estimate
        .note
        .get_or_insert_with(String::new)
        .push_str(&text);
}

fn pairs(map: &Map) -> String {
    map.iter()
        .map(|(key, slot)| format!("{key}={slot}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub const MAP_FILE: &str = "The slot map names a filament outside the file's reported list. Map only filaments listed in the file, then prepare again.";

pub(crate) fn check_file_map(
    bytes: &[u8],
    selected: Option<&str>,
) -> Result<(), crate::backend::Error> {
    let Some(selected) = selected else {
        return Ok(());
    };
    let map = super::parse_map(selected).map_err(crate::backend::Error::Refused)?;
    let count = requirements(bytes).material.len();
    if count > 0
        && map
            .keys()
            .any(|key| key.parse::<usize>().is_ok_and(|id| id > count))
    {
        return Err(crate::backend::Error::Refused(MAP_FILE.into()));
    }
    Ok(())
}

/// Unknown occupancy or material never establishes a usable chosen slot. File colors,
/// when present, must match as well. This does not select a replacement slot.
pub(crate) fn check_selected(
    bytes: &[u8],
    slots: &[Slot],
    map: &Map,
) -> Result<(), crate::backend::Error> {
    let needs = requirements(bytes);
    for (filament, selected) in map {
        let index = filament
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=64).contains(n) && n.to_string() == filament.as_str())
            .and_then(|n| n.checked_sub(1));
        let material = index
            .and_then(|n| needs.material.get(n))
            .and_then(Option::as_deref);
        let color = index
            .and_then(|n| needs.colors.get(n))
            .and_then(Option::as_deref);
        let fits = slots
            .iter()
            .take(64)
            .filter(|s| s.slot == *selected)
            .collect::<Vec<_>>();
        let valid = matches!(fits.as_slice(), [slot] if slot.empty == Some(false)
            && slot.material.as_deref().is_some_and(|have| material.is_none_or(|need| need.eq_ignore_ascii_case(have)))
            && color.is_none_or(|need| slot.color.as_deref().is_some_and(|have| same_color(need, have))));
        if index.is_none()
            || index.is_some_and(|n| !needs.material.is_empty() && n >= needs.material.len())
            || *selected > 15
            || !valid
        {
            return Err(crate::backend::Error::NotSent(super::start::CHOICE.into()));
        }
    }
    Ok(())
}
