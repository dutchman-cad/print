//! Whether an OrcaSlicer print preset is made for a printer preset, told to its command line in
//! the only way that it takes.
//!
//! Seen with the Flatpak of OrcaSlicer 2.3.0: the command line compares one name with the print
//! preset's `compatible_printers`. For a built-in printer preset that is its name, for a user's own
//! one the name in `inherits`. It refuses a print preset without such a list, also when a
//! `compatible_printers_condition` allows the printer, and a user's preset without `inherits`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

const PRINTERS: &str = "compatible_printers";
const MAX_CONDITION: usize = 4096;

/// The first text of a setting, which is either a text or a list with one for each extruder.
fn first<'a>(preset: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    nth(preset, key, 0)
}

fn nth<'a>(preset: &'a Map<String, Value>, key: &str, index: usize) -> Option<&'a str> {
    match preset.get(key)? {
        Value::Array(values) => values.get(index)?.as_str(),
        Value::String(text) if index == 0 => Some(text),
        _ => None,
    }
}

/// Keeps what a user's own printer preset is based on: the built-in preset, else the preset it
/// started from. Returns whether the preset changed.
pub(super) fn keep_base(preset: &mut Map<String, Value>, base: &str) -> bool {
    // Without this key the slicer refuses the preset whatever its base is.
    if !preset.contains_key("from") {
        return false;
    }
    preset.insert("from".into(), "User".into());
    preset.insert("inherits".into(), base.into());
    true
}

/// The print preset to use with this printer preset: a copy in `folder` when the slicer would
/// refuse the pair although the preset is made for the printer.
pub(super) fn fit_files(
    printer: &Path,
    process: &Path,
    folder: &Path,
) -> Result<Option<PathBuf>, String> {
    let printer = super::read_preset(printer, &mut 0)?;
    let mut process = super::read_preset(process, &mut 0)?;
    let (Some(printer), Some(preset)) = (printer.as_object(), process.as_object_mut()) else {
        return Err("Cannot read Orca preset settings.".into());
    };
    if !fit(printer, preset) {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(&process).map_err(|_| "Cannot encode Orca preset settings.")?;
    let path = folder.join("dutchman-process.json");
    std::fs::write(&path, bytes).map_err(|e| format!("Cannot save resolved Orca preset: {e}"))?;
    Ok(Some(path))
}

/// Adds the name that the slicer looks for when the print preset is made for the printer. A pair
/// that does not fit, or where that is not clear, stays as it is for the slicer to refuse.
fn fit(printer: &Map<String, Value>, process: &mut Map<String, Value>) -> bool {
    let (Some(from), Some(name)) = (first(printer, "from"), first(printer, "name")) else {
        return false;
    };
    let base = first(printer, "inherits").filter(|base| !base.is_empty());
    let wanted = if from.eq_ignore_ascii_case("system") {
        name
    } else {
        base.unwrap_or(name)
    };
    let mut listed: Vec<String> = match process.get(PRINTERS) {
        Some(Value::Array(names)) => names
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::String(name)) => vec![name.clone()],
        _ => Vec::new(),
    };
    listed.retain(|name| !name.is_empty());
    if listed.iter().any(|name| name == wanted) {
        return false;
    }
    let fits = if listed.is_empty() {
        // A preset that names no printer in any way is for all of them.
        first(process, "compatible_printers_condition")
            .map(str::trim)
            .filter(|condition| !condition.is_empty())
            .is_none_or(|condition| holds(condition, printer) == Some(true))
    } else {
        listed.iter().any(|listed| listed == name)
    };
    if fits {
        listed.push(wanted.to_owned());
        process.insert(PRINTERS.into(), listed.into());
    }
    fits
}

/// Whether a condition holds for the printer preset. Only the forms that built-in presets use are
/// known; for anything else the answer is none.
fn holds(condition: &str, printer: &Map<String, Value>) -> Option<bool> {
    if condition.len() > MAX_CONDITION {
        return None;
    }
    let mut all = true;
    for part in condition.split(" and ") {
        all &= part_holds(part.trim(), printer)?;
    }
    Some(all)
}

fn part_holds(part: &str, printer: &Map<String, Value>) -> Option<bool> {
    if let Some((key, pattern)) = part.split_once("=~") {
        return matches(value(key, printer)?, pattern);
    }
    if let Some((key, pattern)) = part.split_once("!~") {
        return matches(value(key, printer)?, pattern).map(|found| !found);
    }
    if let Some((key, wanted)) = part.split_once("==") {
        return equal(value(key, printer)?, wanted);
    }
    if let Some((key, wanted)) = part.split_once("!=") {
        return equal(value(key, printer)?, wanted).map(|same| !same);
    }
    let (key, wanted) = part
        .strip_prefix('!')
        .map_or((part, true), |key| (key, false));
    match value(key, printer)?.trim() {
        "1" | "true" => Some(wanted),
        "0" | "false" => Some(!wanted),
        _ => None,
    }
}

/// The setting that `key` or `key[0]` names.
fn value<'a>(key: &str, printer: &'a Map<String, Value>) -> Option<&'a str> {
    let key = key.trim();
    let (key, index) = match key.split_once('[') {
        Some((key, index)) => (key, index.strip_suffix(']')?.parse().ok()?),
        None => (key, 0),
    };
    nth(printer, key, index)
}

/// Whether a text matches `/.*TEXT.*/`. Another pattern has no answer.
fn matches(text: &str, pattern: &str) -> Option<bool> {
    let part = pattern
        .trim()
        .strip_prefix("/.*")?
        .strip_suffix(".*/")
        .filter(|part| !part.is_empty())?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ');
    part.chars().all(plain).then(|| text.contains(part))
}

/// Whether a setting equals a number or a quoted text.
fn equal(text: &str, wanted: &str) -> Option<bool> {
    let wanted = wanted.trim();
    if let Some(wanted) = wanted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return (!wanted.contains(['"', '\\'])).then(|| text == wanted);
    }
    let (left, right): (f64, f64) = (text.trim().parse().ok()?, wanted.parse().ok()?);
    (left.is_finite() && right.is_finite()).then(|| (left - right).abs() < 1e-9)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    /// The printer list that the job's copy gets, or none when the preset stays as it is.
    fn fitted(printer: Value, process: Value) -> Option<Value> {
        let mut process = map(process);
        let before = process.clone();
        if fit(&map(printer), &mut process) {
            Some(process.get(PRINTERS).unwrap().clone())
        } else {
            assert_eq!(process, before);
            None
        }
    }

    #[test]
    fn the_slicer_is_told_of_a_printer_that_the_preset_is_made_for() {
        let built_in = json!({"name":"One 0.4","from":"system","printer_notes":["a\nMODEL_ONE\nb"],"nozzle_diameter":["0.4"]});
        let own = json!({"name":"My One","from":"User","inherits":"One 0.4"});
        for (printer, process, expected) in [
            // Already named.
            (&built_in, json!({PRINTERS:["One 0.4"]}), None),
            (&own, json!({PRINTERS:["One 0.4"]}), None),
            // Made for another printer.
            (&built_in, json!({PRINTERS:["Two 0.4"]}), None),
            (&own, json!({PRINTERS:["Two 0.4"]}), None),
            // Made for the user's printer preset itself.
            (
                &own,
                json!({PRINTERS:["My One"]}),
                Some(json!(["My One", "One 0.4"])),
            ),
            // For every printer.
            (&built_in, json!({}), Some(json!(["One 0.4"]))),
            (
                &built_in,
                json!({PRINTERS:[""],"compatible_printers_condition":""}),
                Some(json!(["One 0.4"])),
            ),
            (
                &built_in,
                json!({"compatible_printers_condition":"printer_notes=~/.*MODEL_ONE.*/ and nozzle_diameter[0]==0.4"}),
                Some(json!(["One 0.4"])),
            ),
            (
                &built_in,
                json!({"compatible_printers_condition":"printer_notes=~/.*MODEL_TWO.*/"}),
                None,
            ),
            (
                &built_in,
                json!({"compatible_printers_condition":"num_extruders>1"}),
                None,
            ),
            // The list goes before the condition.
            (
                &built_in,
                json!({PRINTERS:["Two 0.4"],"compatible_printers_condition":"nozzle_diameter[0]==0.4"}),
                None,
            ),
        ] {
            assert_eq!(
                fitted(printer.clone(), process.clone()),
                expected,
                "{process}"
            );
        }
        // A preset that does not say where it is from is refused anyway.
        assert_eq!(fitted(json!({"name":"One 0.4"}), json!({})), None);
    }

    #[test]
    fn only_known_conditions_have_an_answer() {
        let printer = map(json!({
            "printer_notes":"MODEL_ONE\nHF_NOZZLE",
            "nozzle_diameter":["0.4","0.60"],
            "single":"1",
            "model":"One",
        }));
        for (condition, expected) in [
            ("printer_notes=~/.*MODEL_ONE.*/", Some(true)),
            ("printer_notes!~/.*HF_NOZZLE.*/", Some(false)),
            ("nozzle_diameter[1]==0.6 and single", Some(true)),
            ("nozzle_diameter[0]!=0.4", Some(false)),
            ("!single", Some(false)),
            ("model==\"One\"", Some(true)),
            ("model != \"One\"", Some(false)),
            ("nozzle_diameter[2]==0.4", None),
            ("nozzle_diameter[x]==0.4", None),
            ("nozzle_diameter[0==0.4", None),
            ("printer_notes=~/MODEL_(ONE|TWO)/", None),
            ("printer_notes=~/.*MODEL.ONE.*/", None),
            ("single or model==\"Two\"", None),
            ("(single)", None),
            ("missing", None),
            ("nozzle_diameter[0]==NaN", None),
            ("", None),
        ] {
            assert_eq!(holds(condition, &printer), expected, "{condition}");
        }
        assert_eq!(holds(&"single and ".repeat(1000), &printer), None);
    }

    #[test]
    fn the_base_of_a_users_printer_preset_is_kept() {
        let mut preset = map(json!({"name":"Mine","from":"system"}));
        assert!(keep_base(&mut preset, "One 0.4"));
        let expected = json!({"name":"Mine","from":"User","inherits":"One 0.4"});
        assert_eq!(Value::Object(preset), expected);
        let mut preset = map(json!({"name":"Mine"}));
        assert!(!keep_base(&mut preset, "One 0.4"));
    }
}
