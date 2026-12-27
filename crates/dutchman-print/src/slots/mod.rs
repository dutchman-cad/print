//! Bounded, read-only filament observations and explicit job mapping review.
mod inventory;
mod mapping;
mod review;
pub(crate) mod start;

pub(crate) use inventory::BambuSlots;
pub use inventory::{duet, moonraker, octoprint};
pub(crate) use mapping::{configured, saved};
pub use mapping::{decode_option, parse_map, Map, MAP_HELP, MAP_UNSUPPORTED};
pub(crate) use review::{append_review, check_file_map, check_selected as review_selected};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Slot {
    /// AMS unit, or absent for a tool or external spool.
    pub unit: Option<u8>,
    /// Absolute AMS tray number (unit * 4 + tray), tool number, or 254 for external.
    pub slot: u8,
    pub material: Option<String>,
    pub color: Option<String>,
    pub name: Option<String>,
    pub remaining_percent: Option<u8>,
    pub active: Option<bool>,
    /// Unknown is different from an explicitly empty tray.
    pub empty: Option<bool>,
    pub source: String,
}

impl Slot {
    fn unknown(slot: u8, source: &str) -> Self {
        Self {
            unit: None,
            slot,
            material: None,
            color: None,
            name: None,
            remaining_percent: None,
            active: None,
            empty: None,
            source: source.into(),
        }
    }
}

fn plain(value: &str) -> Option<String> {
    (!value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control))
        .then(|| value.trim().to_owned())
}

fn color(value: &str) -> Option<String> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    (matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
}

/// Consumable percentages and the selected tool can move without replacing a spool.
/// Start binds the reported identity, material, color and occupancy instead.
pub(crate) fn binding(slots: Vec<Slot>) -> Vec<Slot> {
    slots
        .into_iter()
        .take(64)
        .map(|mut slot| {
            slot.remaining_percent = None;
            slot.active = None;
            slot
        })
        .collect()
}

pub fn words(slots: &[Slot]) -> String {
    if slots.is_empty() {
        return "Filament slots: not reported.".into();
    }
    let mut lines = String::new();
    for slot in slots.iter().take(64) {
        let location = match slot.unit {
            Some(unit) => format!("Unit {unit}, slot {}", slot.slot),
            None if slot.slot == 254 => "External spool".into(),
            None => format!("Tool {}", slot.slot),
        };
        lines.push_str(&format!(
            "{location}: {}",
            slot.material.as_deref().unwrap_or("material not reported")
        ));
        if slot.empty == Some(true) {
            lines.push_str(", empty");
        }
        if let Some(color) = &slot.color {
            lines.push_str(&format!(", color {color}"));
        }
        if let Some(name) = &slot.name {
            lines.push_str(&format!(", {name}"));
        }
        if let Some(percent) = slot.remaining_percent {
            lines.push_str(&format!(", {percent}% remaining"));
        }
        if slot.active == Some(true) {
            lines.push_str(", active");
        }
        lines.push_str(&format!(" ({}).\n", slot.source));
    }
    lines.trim_end().to_owned()
}

/// The ordinary file digest plus the exact saved review, including its explicit slot map.
/// No slot data is read from disk on the Stop or Cancel path.
pub(crate) async fn review_digest(
    safety: &crate::safety::Safety,
    job: Option<&str>,
    action: &str,
) -> Result<Option<String>, crate::backend::Error> {
    use crate::backend::Backend;
    let digest = safety.review_digest(job).await?;
    if action != "start" {
        return Ok(digest);
    }
    match (digest, job) {
        (Some(digest), Some(id)) => {
            let note = safety.job(id).await?.estimate.note;
            let bytes = serde_json::to_vec(&(digest, note))
                .map_err(|_| crate::backend::Error::Unavailable)?;
            Ok(Some(crate::safety::hash(&bytes)))
        }
        _ => Ok(None),
    }
}

pub(crate) fn snapshot(slots: Vec<Slot>) -> Result<serde_json::Value, crate::backend::Error> {
    serde_json::to_value(binding(slots)).map_err(|_| crate::backend::Error::Unavailable)
}

const CHANGED: &str =
    "The filament slots changed since this job was prepared. Check them, then prepare and review again.";
pub(crate) fn check_snapshot(
    saved: &serde_json::Value,
    slots: Vec<Slot>,
) -> Result<(), crate::backend::Error> {
    if saved.is_null() {
        return Ok(());
    } // Jobs prepared before slot reporting.
    let matches = saved
        .as_array()
        .filter(|a| a.len() <= 64)
        .and_then(|_| serde_json::from_value::<Vec<Slot>>(saved.clone()).ok())
        .is_some_and(|old| old == binding(slots));
    if matches {
        Ok(())
    } else {
        Err(crate::backend::Error::NotSent(CHANGED.into()))
    }
}

pub(crate) fn redact(slots: &mut [Slot], secrets: &[Option<&str>]) {
    for slot in slots.iter_mut().take(64) {
        for value in [&mut slot.material, &mut slot.color, &mut slot.name]
            .into_iter()
            .flatten()
        {
            for secret in secrets.iter().flatten().filter(|s| !s.is_empty()) {
                *value = value.replace(*secret, "[redacted]");
            }
        }
    }
}

#[cfg(test)]
mod tests;
