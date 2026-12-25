use super::{color, plain, Slot};
use serde_json::Value;
use std::collections::BTreeMap;

fn number(value: &Value) -> Option<u8> {
    value
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .or_else(|| value.as_str().filter(|s| s.len() <= 3)?.parse().ok())
}

/// Bambu field shapes already used by the material guard, plus remembered tray_color,
/// remain and tray_now fields. No field is confirmed on a real printer, and none establishes readiness.
#[derive(Clone, Default)]
pub(crate) struct BambuSlots {
    trays: BTreeMap<u8, Slot>,
    active: Option<u8>,
}
impl BambuSlots {
    pub(crate) fn update(&mut self, print: &serde_json::Map<String, Value>) {
        if let Some(units) = print.get("ams").and_then(|a| a.get("ams")) {
            let valid = units.as_array().filter(|a| a.len() <= 4).filter(|units| {
                let mut seen = std::collections::BTreeSet::new();
                units.iter().all(|unit| {
                    let id = unit.get("id").and_then(number).filter(|id| *id < 4);
                    id.is_some_and(|id| seen.insert(id))
                        && unit.get("tray").is_none_or(|v| {
                            let mut seen = std::collections::BTreeSet::new();
                            v.as_array().is_some_and(|trays| {
                                trays.len() <= 4
                                    && trays.iter().all(|tray| {
                                        tray.get("id")
                                            .and_then(number)
                                            .filter(|id| *id < 4)
                                            .is_some_and(|id| seen.insert(id))
                                    })
                            })
                        })
                })
            });
            if let Some(units) = valid {
                if units.is_empty() {
                    self.trays.retain(|id, _| *id == 254);
                }
                for unit in units {
                    let Some(id) = unit.get("id").and_then(number) else {
                        continue;
                    };
                    let Some(trays) = unit.get("tray").and_then(Value::as_array) else {
                        continue;
                    };
                    if trays.is_empty() {
                        self.trays.retain(|_, slot| slot.unit != Some(id));
                    }
                    for tray in trays {
                        if let Some(tray_id) = tray.get("id").and_then(number) {
                            self.tray(id * 4 + tray_id, Some(id), tray);
                        }
                    }
                }
            } else {
                self.trays.retain(|id, _| *id == 254);
            }
        }
        if let Some(tray) = print.get("vt_tray") {
            self.tray(254, None, tray);
        }
        if let Some(now) = print.get("ams").and_then(|a| a.get("tray_now")) {
            self.active = number(now).filter(|id| *id < 16 || *id == 254);
        }
        for slot in self.trays.values_mut() {
            slot.active = self.active.map(|id| slot.slot == id);
        }
    }
    fn tray(&mut self, id: u8, unit: Option<u8>, value: &Value) {
        let slot = self
            .trays
            .entry(id)
            .or_insert_with(|| Slot::unknown(id, "Bambu report; not confirmed on a real printer"));
        slot.unit = unit;
        // id alone is the existing material guard's empty/cleared shape. Do not
        // carry a previous color or percent over to a replacement or cleared spool.
        let cleared = value
            .as_object()
            .is_none_or(|o| o.is_empty() || (o.len() == 1 && o.contains_key("id")));
        if cleared {
            *slot = Slot::unknown(id, "Bambu report; not confirmed on a real printer");
            slot.unit = unit;
            slot.empty = value.is_object().then_some(true);
            return;
        }
        if let Some(material) = value.get("tray_type") {
            let material_value = material.as_str().and_then(plain);
            if material_value != slot.material {
                slot.color = None;
                slot.remaining_percent = None;
            }
            slot.material = material_value;
            slot.empty = material.as_str().map(|text| text.is_empty());
        }
        if let Some(value) = value.get("tray_color") {
            slot.color = value.as_str().and_then(color);
        }
        if let Some(value) = value.get("remain") {
            slot.remaining_percent = number(value).filter(|n| *n <= 100);
        }
    }
    pub(crate) fn slots(&self) -> Vec<Slot> {
        self.trays.values().cloned().collect()
    }
}

/// Only identities already in the ordinary status response are used. A heater is
/// not proof of a loaded spool, so all filament attributes stay unknown.
pub fn moonraker(objects: &Value) -> Vec<Slot> {
    let active = objects
        .pointer("/toolhead/extruder")
        .and_then(Value::as_str);
    let mut slots = BTreeMap::new();
    for (name, _) in objects
        .as_object()
        .into_iter()
        .flat_map(|o| o.iter())
        .take(1024)
    {
        let number = if name == "extruder" {
            Some(0)
        } else {
            name.strip_prefix("extruder")
                .filter(|s| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|n| *n < 64)
        };
        if let Some(id) = number {
            let mut slot = Slot::unknown(id, "Moonraker status; filament not reported");
            slot.name = Some(name.clone());
            slot.active = active.map(|active| active == name.as_str());
            slots.insert(id, slot);
        }
    }
    slots.into_values().collect()
}

pub fn octoprint(data: &Value) -> Vec<Slot> {
    let mut slots = BTreeMap::new();
    for (name, _) in data
        .get("temperature")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|o| o.iter())
        .take(128)
    {
        if let Some(id) = name
            .strip_prefix("tool")
            .filter(|s| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| *n < 64)
        {
            let mut slot = Slot::unknown(id, "OctoPrint status; filament not reported");
            slot.name = Some(name.clone());
            slots.insert(id, slot);
        }
    }
    slots.into_values().collect()
}

pub fn duet(tools: &Value, state: &Value) -> Vec<Slot> {
    let mut slots = BTreeMap::new();
    for tool in tools.as_array().into_iter().flatten().take(64) {
        if let Some(id) = tool.get("number").and_then(number).filter(|n| *n < 64) {
            let mut slot = Slot::unknown(id, "Duet tools; filament not reported");
            slot.active = state
                .get("currentTool")
                .and_then(Value::as_i64)
                .map(|n| n == i64::from(id));
            slots.insert(id, slot);
        }
    }
    slots.into_values().collect()
}
