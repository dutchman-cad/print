use crate::backend::Error;
use std::collections::BTreeMap;

pub type Map = BTreeMap<String, u8>;
pub const MAP_HELP: &str = "Use slot_map as filament=slot pairs, such as 1=3,2=0; use distinct filament numbers 1–64 and slots 0–15, within 256 bytes.";
pub const MAP_UNSUPPORTED: &str = "Slot mapping is not supported yet for this printer. Leave out slot_map and review the printer's own tool assignments.";

pub fn parse_map(text: &str) -> Result<Map, String> {
    if text.is_empty() || text.len() > 256 {
        return Err(MAP_HELP.into());
    }
    let mut map = Map::new();
    for pair in text.split(',').take(65) {
        let (filament, slot) = pair.split_once('=').ok_or(MAP_HELP)?;
        let number: u8 = filament.parse().map_err(|_| MAP_HELP)?;
        let tray: u8 = slot.parse().map_err(|_| MAP_HELP)?;
        if !(1..=64).contains(&number)
            || tray > 15
            || number.to_string() != filament
            || tray.to_string() != slot
            || map.insert(filament.into(), tray).is_some()
            || map.len() > 64
        {
            return Err(MAP_HELP.into());
        }
    }
    Ok(map)
}

pub(crate) fn configured(
    printer: &crate::config::Printer,
    selected: Option<&str>,
) -> Result<crate::config::Printer, Error> {
    let mut config = printer.clone();
    if let Some(text) = selected {
        if printer.kind.as_deref() != Some("bambu") {
            return Err(Error::Refused(MAP_UNSUPPORTED.into()));
        }
        config.ams_mapping = parse_map(text).map_err(Error::Refused)?;
    }
    Ok(config)
}

/// Keep a damaged new field from breaking job restoration or stopping the service.
/// It is decoded only when reviewing or starting that job, never for Stop or Cancel.
pub(crate) fn saved(value: &serde_json::Value) -> Result<Option<&str>, Error> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(text) => {
            parse_map(text).map_err(|_| {
                Error::Refused("Prepared file or printer changed. Prepare and review again.".into())
            })?;
            Ok(Some(text))
        }
        _ => Err(Error::Refused(
            "Prepared file or printer changed. Prepare and review again.".into(),
        )),
    }
}

/// Saved job options tolerate a damaged feature field during service restoration.
/// The invalid sentinel is refused if anybody tries to prepare with it.
pub fn decode_option<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    use serde::Deserialize;
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text),
        _ => Some(String::new()),
    })
}
