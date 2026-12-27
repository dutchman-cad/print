//! A chosen tray belongs to one reviewed printer and observed load, on every Start path.
use super::{Map, Slot};
use crate::backend::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const CHOICE: &str = "The chosen filament slot is empty, unknown, or does not match the file. Load the required filament, then prepare and review again.";
pub(crate) const OTHER_PRINTER: &str = "This slot choice belongs to another printer. Prepare the original file for that printer and choose its slots again.";

#[derive(Deserialize, Serialize)]
struct Choice {
    map: Map,
    observation: Value,
}

pub(crate) fn capture(selected: Option<&str>, slots: Vec<Slot>) -> Result<Value, Error> {
    let Some(selected) = selected else {
        return Ok(Value::Null);
    };
    let choice = Choice {
        map: super::parse_map(selected).map_err(Error::Refused)?,
        observation: super::snapshot(slots)?,
    };
    serde_json::to_value(choice).map_err(|_| Error::Unavailable)
}

pub(crate) fn check(saved: &Value, slots: Vec<Slot>, bytes: &[u8]) -> Result<(), Error> {
    if saved.is_null() {
        return Ok(());
    }
    let choice: Choice =
        serde_json::from_value(saved.clone()).map_err(|_| Error::NotSent(CHOICE.into()))?;
    if choice.map.is_empty() || choice.map.len() > 64 || !choice.observation.is_array() {
        return Err(Error::NotSent(CHOICE.into()));
    }
    super::check_snapshot(&choice.observation, slots.clone())?;
    super::review::check_selected(bytes, &slots, &choice.map)
}
