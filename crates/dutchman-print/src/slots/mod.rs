//! Bounded, read-only reports of the filament slots a printer names.
mod inventory;

pub(crate) use inventory::BambuSlots;
pub use inventory::{duet, moonraker, octoprint};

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
