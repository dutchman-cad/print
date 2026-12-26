//! Files that were sliced elsewhere. They skip only the slicer: everything after it is the same
//! as for a file Print sliced itself.

use std::collections::BTreeSet;
use std::path::Path;

use crate::backend::{Error, Options};
use crate::config::Printer;
use crate::slicer::{output, OutputKind, Prepared};
use crate::upload::ModelKind;

const PRESETS: &str = "This file is already sliced, so slicer presets do not apply to it. Leave out the printer, print, and filament profiles, or choose a .3mf or .stl model.";
const PLATE_ONLY: &str = "A plate can only be chosen for an already sliced 3MF on a Bambu printer. Leave out the plate number.";
const PLATE_UNSLICED: &str = "This 3MF is a project that is not sliced yet, so it has no plate to choose. Leave out the plate number, or export a sliced .gcode.3mf file from the slicer.";
const PLATE_NUMBER: &str = "Use a whole number from 1 in the plate field, such as 2.";
/// How many plate numbers a refusal lists.
const LISTED: usize = 20;
const NOZZLE: &str = "The file has no nozzle diameter, so it cannot be checked. In the slicer's start G-code, add the comment line ; nozzle_diameter = 0.4, with the size the file is sliced for. Then export the file again.";

fn bambu(printer: &Printer) -> bool {
    printer.kind.as_deref() == Some("bambu")
}

/// The plate of a saved job that does not name one, as earlier versions saved it.
pub(crate) fn first_plate() -> u32 {
    1
}

/// Whether a saved job leaves its plate out.
pub(crate) fn is_first_plate(plate: &u32) -> bool {
    *plate == first_plate()
}

/// Refuses a plate number for anything but an already sliced 3MF on a Bambu printer.
pub(crate) fn check_no_plate(options: &Options) -> Result<(), Error> {
    if options.plate.is_some() {
        return Err(Error::Refused(PLATE_ONLY.into()));
    }
    Ok(())
}

/// Reads the plate field of an upload.
pub(crate) fn plate_field(value: &str) -> Result<u32, &'static str> {
    value
        .parse::<u32>()
        .ok()
        .filter(|number| *number > 0 && number.to_string() == value)
        .ok_or(PLATE_NUMBER)
}

fn list(plates: &BTreeSet<u32>) -> String {
    let mut list = plates
        .iter()
        .take(LISTED)
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let more = plates.len().saturating_sub(LISTED);
    if more > 0 {
        list.push_str(&format!(" and {more} more"));
    }
    list
}

/// The one plate that everything about a sliced 3MF is read from, and what to tell the person.
pub(crate) fn choose(plates: &BTreeSet<u32>, chosen: Option<u32>) -> Result<(u32, String), String> {
    let count = plates.len();
    let plate = match chosen {
        Some(plate) if plates.contains(&plate) => plate,
        Some(plate) => {
            return Err(format!(
                "This sliced 3MF has no sliced plate {plate}. Its sliced plates are: {}. Choose one of those, or slice plate {plate} and export the file again.",
                list(plates)
            ))
        }
        None => match plates.first() {
            Some(only) if count == 1 => *only,
            _ => {
                return Err(format!(
                    "This sliced 3MF has several sliced plates, and Print does not guess which to print. Choose one with --plate or the plate field: {}.",
                    list(plates)
                ))
            }
        },
    };
    let note = if count == 1 {
        format!(" The file has one sliced plate, plate {plate}, which is printed.")
    } else {
        format!(" The file has {count} sliced plates; only plate {plate} is printed.")
    };
    Ok((plate, note))
}

fn check_presets(options: &Options) -> Result<(), Error> {
    if options.printer_profile.is_some()
        || options.print_profile.is_some()
        || options.filament_profile.is_some()
    {
        return Err(Error::Refused(PRESETS.into()));
    }
    Ok(())
}

/// Whether this printer takes text G-code that is already sliced, with these options.
pub(crate) fn check_gcode(printer: &Printer, options: &Options) -> Result<(), Error> {
    if bambu(printer) {
        return Err(Error::Refused("Bambu printers need a sliced 3MF, not G-code. Export the sliced plate as a .gcode.3mf file and choose that.".into()));
    }
    check_no_plate(options)?;
    check_presets(options)
}

/// Whether this printer takes binary G-code, with these options. Only PrusaLink does.
pub(crate) fn check_bgcode(printer: &Printer, options: &Options) -> Result<(), Error> {
    if !matches!(printer.kind.as_deref(), None | Some("prusalink")) {
        return Err(Error::Refused(crate::upload::BINARY_GCODE.into()));
    }
    check_no_plate(options)?;
    check_presets(options)
}

/// Refuses a model for a printer that has no slicer.
pub(crate) fn needs_slicer() -> Error {
    Error::Refused("This printer has slicer = \"none\", so it only takes files that are already sliced. Choose a sliced text .gcode file (for a PrusaLink printer, also .bgcode; for a Bambu printer, a sliced .gcode.3mf), or turn a slicer on: in the configuration, remove slicer = \"none\" from this printer, give it its three preset names, and add a [slicer] table if there is none. Then restart serve.".into())
}

/// Adds how to fix it to the refusal of a file without a nozzle comment.
pub(crate) fn explain_nozzle(error: Error) -> Error {
    match error {
        Error::Refused(message) if message.starts_with("Sliced nozzle diameter is missing.") => {
            Error::Refused(NOZZLE.into())
        }
        error => error,
    }
}

/// Reads a file that is already sliced, as fresh slicer output is read. Returns nothing for a
/// model that still needs slicing.
pub(crate) async fn read(
    input: &Path,
    printer: &Printer,
    options: &Options,
) -> Result<Option<Prepared>, Error> {
    let mut binary = false;
    let three_mf = match ModelKind::from_name(input) {
        Some(ModelKind::Gcode) => {
            check_gcode(printer, options)?;
            false
        }
        Some(ModelKind::Bgcode) => {
            check_bgcode(printer, options)?;
            binary = true;
            false
        }
        Some(ModelKind::ThreeMf) if bambu(printer) => true,
        _ => {
            check_no_plate(options)?;
            return Ok(None);
        }
    };
    let input = input.to_path_buf();
    // The archive's contents decide. A name only tells what the sender meant.
    let named = options
        .name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".gcode.3mf"));
    let options = options.clone();
    let turn = match binary {
        true => crate::upload::unpack_turn(ModelKind::Bgcode).await,
        false => None,
    };
    let volume = printer.build_volume.is_some();
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        if binary {
            return output::sliced_binary(&input, volume)
                .map(Some)
                .map_err(Error::Refused);
        }
        if !three_mf {
            return output::sliced(&input, OutputKind::Gcode, first_plate(), "", volume)
                .map(Some)
                .map_err(Error::Refused);
        }
        // A file that cannot be listed is refused where every 3MF is.
        let plates = output::sliced_plates(&input).unwrap_or_default();
        if plates.is_empty() {
            return if named {
                Err(Error::Refused("This .gcode.3mf file has no sliced plate. Slice a plate and export the file again, or choose a .3mf project.".into()))
            } else if options.plate.is_some() {
                Err(Error::Refused(PLATE_UNSLICED.into()))
            } else {
                Ok(None)
            };
        }
        check_presets(&options)?;
        let (plate, note) = choose(&plates, options.plate).map_err(Error::Refused)?;
        output::sliced(&input, OutputKind::ThreeMf, plate, &note, volume)
            .map(Some)
            .map_err(Error::Refused)
    })
    .await
    .map_err(|_| Error::Failed("Cannot read the sliced file. Prepare it again.".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_plate_is_chosen_or_the_plates_are_listed() {
        let pick = |plates: &[u32], chosen| {
            choose(&plates.iter().copied().collect(), chosen).map(|(plate, _)| plate)
        };
        assert_eq!(pick(&[3], None), Ok(3));
        assert!(pick(&[1, 2], None).is_err_and(|e| e.ends_with("field: 1, 2.")));
        assert_eq!(pick(&[1, 2, 3], Some(2)), Ok(2));
        assert!(pick(&[2, 3], None).is_err_and(|e| e.ends_with("field: 2, 3.")));
        assert!(pick(&[1], Some(2)).is_err_and(|e| e.contains("no sliced plate 2.")));
        let many: Vec<u32> = (2..=30).collect();
        assert!(pick(&many, None).is_err_and(|e| e.ends_with("21 and 9 more.")));
        for bad in ["0", "01", "+1", "-1", "two", "4294967296"] {
            assert_eq!(plate_field(bad), Err(PLATE_NUMBER), "{bad}");
        }
        assert_eq!(plate_field("12"), Ok(12));
    }
}
