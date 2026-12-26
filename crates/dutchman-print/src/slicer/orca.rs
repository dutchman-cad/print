//! What the real OrcaSlicer command line needs beyond its documented arguments, and plain words
//! for the refusals it gives. Learned by running OrcaSlicer 2.3.0, never from its source.

use serde_json::{Map, Value};

/// Lets OrcaSlicer open a project that it counts as saved by a newer version.
pub(super) const ALLOW_NEWER: &str = "--allow-newer-file=1";

/// Added to the estimate when that was needed.
pub(super) fn newer_note() -> String {
    "OrcaSlicer's command line counts this project as saved by a newer version, also when the same OrcaSlicer saved it, and Print sliced it anyway. If a newer slicer saved it, settings that yours does not know may be left out.".into()
}

/// Added to the estimate of a project with several plates, which are all sliced.
pub(super) fn plates_note(count: usize, plate: u32) -> String {
    format!("The project has {count} plates with parts; only plate {plate} is printed. For another plate, slice it in OrcaSlicer, export that plate as G-code (for a Bambu printer, as a sliced file), and add the file.")
}

const RESET: &str = "G92 E0";

/// A printer model description. It stands among the printer presets but cannot be sliced with.
pub(super) fn is_model(preset: &Value) -> bool {
    preset.get("type").and_then(Value::as_str) == Some("machine_model")
}

/// Adds the extruder reset that OrcaSlicer demands at each layer with relative extrusion, when a
/// complete printer preset has none. Its command line refuses its own Bambu Lab A1 preset without
/// it. With relative extrusion the command moves nothing. Returns whether the preset changed.
///
/// A preset that does not state the key gets it too. That takes nothing from a 3MF project with
/// G-code of its own: the printer preset replaces all of the project's printer settings, and a key
/// that it does not state counts as empty. OrcaSlicer 2.3.0 refused such a project without this.
pub(super) fn reset_each_layer(preset: &mut Map<String, Value>) -> bool {
    // Only a complete printer preset names its G-code flavor.
    if !preset.contains_key("gcode_flavor") {
        return false;
    }
    let first = |key: &str| match preset.get(key) {
        Some(Value::Array(values)) => values.first().and_then(Value::as_str),
        value => value.and_then(Value::as_str),
    };
    // Extrusion is relative unless the preset says otherwise.
    if first("use_relative_e_distances").is_some_and(|value| value.trim() != "1") {
        return false;
    }
    let before = "before_layer_change_gcode";
    if [before, "layer_change_gcode"]
        .into_iter()
        .filter_map(first)
        .any(|gcode| gcode.contains(RESET))
    {
        return false;
    }
    let gcode = match first(before).map(str::trim_end) {
        None | Some("") => RESET.to_owned(),
        Some(own) => format!("{own}\n{RESET}"),
    };
    preset.insert(before.into(), gcode.into());
    true
}

/// Whether OrcaSlicer refused the project only for the version that saved it.
pub(super) fn newer_project(out: &str) -> bool {
    out.contains("Version Check: File Version") && out.contains("not supported by current cli")
}

/// Whether Flatpak failed before it started the slicer, as it can right after another run ended.
pub(super) fn never_started(out: &str, err: &str) -> bool {
    out.trim().is_empty() && err.trim_start().starts_with("bwrap: ")
}

const BED: &str = "No part fits completely inside the print volume. Choose a smaller model, or a printer profile for a larger printer. In a project with several plates, delete the plates whose parts do not fit.";
const PAIR: &str = "The print profile is not made for this printer profile. Choose one that is; `dutchman-print profiles --kind print` lists the names.";
const START: &str = "Flatpak could not start OrcaSlicer. Prepare the job again.";
const RESET_NEEDED: &str = "OrcaSlicer needs G92 E0 in the printer profile's before-layer-change G-code. Add it in OrcaSlicer and save the profile.";
const EMPTY: &str =
    "This file has no part to print. Add one, or switch one on, and save the file again.";
const FOLDER: &str = "OrcaSlicer cannot read the job folder. A Flatpak sees your home folder but not the system's temporary folder: set --data-dir to a folder in your home folder.";

/// What a refusal means and what to do next, for the refusals that were seen.
pub(super) fn advice(out: &str, err: &str) -> Option<&'static str> {
    let says = |text: &str| out.contains(text) || err.contains(text);
    if never_started(out, err) {
        Some(START)
    } else if says("No such file: ") && says("/input.") {
        // Print has just read this file, so only the slicer cannot see it.
        Some(FOLDER)
    } else if says("no object is fully inside the print volume") {
        Some(BED)
    } else if says("couldn't be read because it's empty") {
        Some(EMPTY)
    } else if says("process not compatible with printer") {
        Some(PAIR)
    } else if says("Relative extruder addressing requires resetting") {
        Some(RESET_NEEDED)
    } else {
        None
    }
}

/// The advice inside a slicer error, which has no profile name and no path. A real printer's
/// refusal shows only this part of the error.
pub(crate) fn public(error: &str) -> Option<&'static str> {
    [BED, PAIR, START, RESET_NEEDED, FOLDER, EMPTY]
        .into_iter()
        .find(|advice| error.contains(advice))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn reset(preset: Value) -> Option<String> {
        let mut preset = preset.as_object().unwrap().clone();
        let before = preset.clone();
        if reset_each_layer(&mut preset) {
            let gcode = preset.get("before_layer_change_gcode").unwrap();
            Some(gcode.as_str().unwrap().into())
        } else {
            assert_eq!(preset, before);
            None
        }
    }

    #[test]
    fn only_a_relative_printer_preset_without_a_reset_gets_one() {
        let flavor = "marlin";
        for (preset, expected) in [
            (json!({"gcode_flavor":flavor}), Some("G92 E0")),
            (
                json!({"gcode_flavor":flavor,"layer_change_gcode":"M73 L1"}),
                Some("G92 E0"),
            ),
            (
                json!({"gcode_flavor":[flavor],"use_relative_e_distances":["1"],"before_layer_change_gcode":"; next\n"}),
                Some("; next\nG92 E0"),
            ),
            // OrcaSlicer refuses the reset with absolute extrusion.
            (
                json!({"gcode_flavor":flavor,"use_relative_e_distances":"0"}),
                None,
            ),
            (
                json!({"gcode_flavor":flavor,"layer_change_gcode":"M73\nG92 E0\n"}),
                None,
            ),
            (
                json!({"gcode_flavor":flavor,"before_layer_change_gcode":["G92 E0"]}),
                None,
            ),
            (json!({"name":"Part of a preset"}), None),
        ] {
            assert_eq!(reset(preset.clone()).as_deref(), expected, "{preset}");
        }
    }

    #[test]
    fn refusals_get_advice_that_can_be_shown_for_a_real_printer() {
        for (out, err, start) in [
            (
                "[error] plate 1: Nothing to be sliced, Either the print is empty or no object is fully inside the print volume after apply.",
                "",
                "No part fits",
            ),
            (
                "[error] run 1: process not compatible with printer.",
                "",
                "The print profile is not made",
            ),
            (
                "",
                "Relative extruder addressing requires resetting the extruder position",
                "OrcaSlicer needs G92 E0",
            ),
            ("", "No such file: /x/input.3mf", "OrcaSlicer cannot read"),
            (
                "/x/input.3mf: The supplied file couldn't be read because it's empty",
                "",
                "This file has no part",
            ),
            ("", "bwrap: Can't get type of source /x", "Flatpak could not"),
        ] {
            let advice = advice(out, err).unwrap();
            assert!(advice.starts_with(start), "{advice}");
            let error = format!("Slicer failed (exit status: 1). {advice}\nstdout:\n/a/private/path");
            assert_eq!(public(&error), Some(advice));
        }
        assert_eq!(advice("another failure", "bad"), None);
        assert_eq!(public("Slicer failed. /a/private/path"), None);
        // The slicer ran, so this is another problem.
        assert!(!never_started("[trace] started", "bwrap: x"));
    }

    #[test]
    fn only_the_version_refusal_is_answered_with_the_option() {
        assert!(newer_project(
            "[error] Version Check: File Version 9.3.0.0 not supported by current cli version 01.02.03.04"
        ));
        assert!(!newer_project("not supported by current cli version"));
        assert!(is_model(&json!({"type":"machine_model"})));
        assert!(!is_model(&json!({"type":"machine"})));
        assert!(!is_model(&json!({})));
    }
}
