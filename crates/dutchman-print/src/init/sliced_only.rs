//! A printer that needs no slicer on this computer: `init` writes `slicer = "none"` for it, so
//! Print takes only files that are already sliced.

use super::{Existing, Flags, Kind, Session, Slicing, Text};

/// The answer, and the value the loader reads.
pub(super) const NAME: &str = "none";

/// Whether these flags choose it, in any letter case.
pub(super) fn given(flags: &Flags) -> bool {
    flags
        .slicer
        .as_deref()
        .is_some_and(|slicer| slicer.eq_ignore_ascii_case(NAME))
}

/// The first given flag that only means something with a slicer.
fn slicer_flag(flags: &Flags) -> Option<(&'static str, &'static str)> {
    [
        (
            "printer-profile",
            "names a slicer preset",
            flags.printer_profile.is_some(),
        ),
        (
            "print-profile",
            "names a slicer preset",
            flags.print_profile.is_some(),
        ),
        (
            "filament-profile",
            "names a slicer preset",
            flags.filament_profile.is_some(),
        ),
        (
            "definition",
            "is for CuraEngine only",
            flags.definition.is_some(),
        ),
        (
            "settings",
            "is for CuraEngine only",
            !flags.settings.is_empty(),
        ),
    ]
    .into_iter()
    .find(|(_, _, given)| *given)
    .map(|(flag, what, _)| (flag, what))
}

/// Whether the file has a slicer table with this name, which `slicer = "none"` would select.
fn name_taken(existing: Option<&Existing>) -> bool {
    existing.is_some_and(|e| e.config.slicers.contains_key(NAME))
}

/// Refuses `--slicer none` together with an answer or a file that contradicts it. The kind was
/// checked before.
pub(super) fn check(flags: &Flags, existing: Option<&Existing>) -> Result<(), String> {
    if !given(flags) {
        return Ok(());
    }
    if let Some((flag, what)) = slicer_flag(flags) {
        return Err(format!(
            "--{flag} {what}, but with --slicer none Print runs no slicer for this printer and takes only files that are already sliced. Leave out --{flag}, or set --slicer to the slicer to use. Nothing was written."
        ));
    }
    if name_taken(existing) {
        return Err("The file has a [slicers.none] table, so slicer = \"none\" would select that slicer. Rename the table, and the slicer line of each printer that uses it, then run init --add again. Nothing was written.".into());
    }
    Ok(())
}

/// Whether the slicer question can offer it: the kind takes sliced files, no flag asks for a
/// slicer, and the name is free.
pub(super) fn offered(kind: &Kind, flags: &Flags, existing: Option<&Existing>) -> bool {
    kind.slicing != Slicing::None && slicer_flag(flags).is_none() && !name_taken(existing)
}

/// The slicer question for a kind that only one slicer works for.
pub(super) fn choose(
    session: &mut Session<'_>,
    fixed: &'static str,
) -> Result<&'static str, String> {
    let title = super::slicer_title(fixed);
    session.say(&format!("This printer slices with {title}."))?;
    session.say(&format!("  1. {fixed:<12} {title}"))?;
    say(session, 2)?;
    session.choose("Slicer (number or name)", &[fixed, NAME], Some(0))
}

/// Its line in the slicer question.
pub(super) fn say(session: &mut Session<'_>, number: usize) -> Result<(), String> {
    session.say(&format!(
        "  {number}. {NAME:<12} I only add files that are already sliced"
    ))
}

/// The printer's lines in the config.
pub(super) fn write(t: &mut Text) {
    t.comment(
        "This printer takes only files that are already sliced, so it needs no slicer here.\n\
         To let Print slice for it, set up a slicer and preset names as in docs/print.md.",
    );
    t.string("slicer", NAME);
}

/// The last steps for such a printer: start the service, then add a sliced file. `config` is
/// the `--config` argument, with its leading space, or empty.
pub(super) fn closing(kind: &str, id: &str, config: &str) -> String {
    let file = if kind == "bambu" {
        "part.gcode.3mf"
    } else {
        "part.gcode"
    };
    let binary = if kind == "prusalink" {
        "\nA binary part.bgcode works too, if the printer can print it."
    } else {
        ""
    };
    format!(
        "Then start the job API, which keeps the queue:\n  dutchman-print{config} serve\n\
         This printer takes only files that are already sliced. While serve runs, add one from another terminal:\n  dutchman-print queue add {file} --printer {id}{binary}"
    )
}
