//! What to tell the person when a slicer fails: its own words, and the next step they call for.
//!
//! The phrases are what PrusaSlicer 2.9.8 printed when it was given invented models and presets.
//! They only choose the advice, so other wording still shows the slicer's message.

use super::last_lines;

/// The first phrase found decides, so the causes that lead to others come first.
const PRUSA: &[(&[&str], &str)] = &[
    (
        &["Configuration wasn't found.", "Failed to load data from the datadir"],
        "The slicer cannot read its data folder. Finish the slicer's setup, or set slicer.datadir to its data folder. A Flatpak or Snap slicer may not be allowed to open that folder.",
    ),
    (
        &["profile '"],
        "The slicer does not have a preset, or the presets do not fit together. Run `dutchman-print profiles` to list the names, and choose print and filament presets made for the printer preset.",
    ),
    (
        &["outside of the print volume"],
        "The model does not fit on the bed of the printer preset. Make it smaller, move it onto the bed in the slicer, or choose a larger printer.",
    ),
    (
        &[
            "Loading of a model file failed",
            "does not contain a valid m",
        ],
        "The slicer cannot read the model. It may be damaged or empty: export it again.",
    ),
    (
        &["No such file: "],
        "The slicer cannot open Print's job folder. A Flatpak or Snap slicer sees only some folders: set --data-dir to a folder below your home folder.",
    ),
];

fn advice(kind: &str, out: &str, err: &str) -> Option<&'static str> {
    if kind == "orcaslicer" {
        return super::orca::advice(out, err);
    }
    let known = if kind == "prusaslicer" { PRUSA } else { &[] };
    known
        .iter()
        .find(|(phrases, _)| {
            phrases
                .iter()
                .any(|phrase| out.contains(phrase) || err.contains(phrase))
        })
        .map(|(_, advice)| *advice)
}

/// The advice of this module that an error contains.
pub(super) fn public(error: &str) -> Option<&'static str> {
    PRUSA
        .iter()
        .map(|(_, advice)| *advice)
        .find(|advice| error.contains(advice))
}

fn with_output(message: &str, out: &str, err: &str) -> String {
    format!("{message}\nstdout:\n{out}\nstderr:\n{err}")
}

/// The slicer reported an error.
pub(super) fn failed(
    kind: &str,
    status: std::process::ExitStatus,
    out: &[u8],
    err: &[u8],
) -> String {
    let (out, err) = (last_lines(out), last_lines(err));
    let advice = advice(kind, &out, &err).unwrap_or("Check its profiles.");
    with_output(&format!("Slicer failed ({status}). {advice}"), &out, &err)
}

/// The slicer reported success but wrote nothing. PrusaSlicer does this for a model that is
/// outside the bed, and says so only in its output.
pub(super) fn no_output(kind: &str, out: &[u8], err: &[u8]) -> String {
    let (out, err) = (last_lines(out), last_lines(err));
    let advice = advice(kind, &out, &err).unwrap_or("Check the model and the slicer's profiles.");
    with_output(
        &format!("Cannot read or save slicer output: the slicer wrote no G-code. {advice}"),
        &out,
        &err,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_prusaslicer_messages_get_their_next_step() {
        for (output, expected) in [
            (
                "All objects are outside of the print volume.",
                "does not fit on the bed",
            ),
            (
                "Error while loading config from profiles: \nMaterial profile 'Example' wasn't found.",
                "dutchman-print profiles",
            ),
            (
                "Print profile 'Fine' is not compatible with printer profile Example.",
                "made for the printer preset",
            ),
            (
                "Failed to load data from the datadir '/example'.",
                "slicer.datadir",
            ),
            (
                "input.3mf: Loading of a model file failed.",
                "cannot read the model",
            ),
            (
                "input.3mf: The 3MF file does not contain a valid mesh.",
                "cannot read the model",
            ),
            ("No such file: /example/input.stl", "--data-dir"),
        ] {
            assert_eq!(public(output), None);
            for (out, err) in [(output, ""), ("", output)] {
                let message = no_output("prusaslicer", out.as_bytes(), err.as_bytes());
                assert!(message.contains(expected), "{message}");
                assert!(message.contains(output), "{message}");
                // A real printer's refusal shows the advice without the slicer's own words.
                let shown = public(&message).unwrap();
                assert!(shown.contains(expected) && !shown.contains(output), "{shown}");
            }
        }
    }

    #[test]
    fn unknown_messages_and_other_slicers_keep_the_general_advice() {
        let bed = b"All objects are outside of the print volume.";
        for (kind, out) in [("cura", &bed[..]), ("prusaslicer", b"something else")] {
            let message = no_output(kind, out, b"");
            assert!(message.contains("Check the model and the slicer's profiles."));
        }
    }

    #[test]
    fn a_very_long_line_does_not_bury_the_reason() {
        let noise = format!("The preset has incorrect keys: {}\n", "key, ".repeat(1000));
        let message = no_output("prusaslicer", noise.as_bytes(), b"last words");
        assert!(message.len() < 1000, "{}", message.len());
        assert!(message.ends_with("last words"), "{message}");
    }
}
