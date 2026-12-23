//! Files that were sliced elsewhere. They skip only the slicer: everything after it is the same
//! as for a file Print sliced itself.

use std::path::Path;

use crate::backend::{Error, Options};
use crate::config::Printer;
use crate::slicer::{output, OutputKind, Prepared};
use crate::upload::ModelKind;

const PRESETS: &str = "This file is already sliced, so slicer presets do not apply to it. Leave out the printer, print, and filament profiles, or choose a .3mf or .stl model.";
const NOZZLE: &str = "The file has no nozzle diameter, so it cannot be checked. In the slicer's start G-code, add the comment line ; nozzle_diameter = 0.4, with the size the file is sliced for. Then export the file again.";

fn bambu(printer: &Printer) -> bool {
    printer.kind.as_deref() == Some("bambu")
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
    check_presets(options)
}

/// Refuses a model for a printer that has no slicer.
pub(crate) fn needs_slicer() -> Error {
    Error::Refused("This printer has slicer = \"none\", so it only takes files that are already sliced. Choose a sliced file, or set a slicer for this printer in the configuration.".into())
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
    let three_mf = match ModelKind::from_name(input) {
        Some(ModelKind::Gcode) => {
            check_gcode(printer, options)?;
            false
        }
        Some(ModelKind::ThreeMf) if bambu(printer) => true,
        _ => return Ok(None),
    };
    let input = input.to_path_buf();
    let model = printer.model.clone();
    // The archive's contents decide. A name only tells what the sender meant.
    let named = options
        .name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".gcode.3mf"));
    let options = options.clone();
    tokio::task::spawn_blocking(move || {
        if !three_mf {
            return output::sliced(&input, OutputKind::Gcode, &model, 1)
                .map(Some)
                .map_err(Error::Refused);
        }
        // A file that cannot be listed is refused where every 3MF is.
        let plates = output::sliced_plates(&input).unwrap_or_default();
        if plates.is_empty() {
            return if named {
                Err(Error::Refused("This .gcode.3mf file has no sliced plate. Slice plate 1 and export the file again, or choose a .3mf project.".into()))
            } else {
                Ok(None)
            };
        }
        check_presets(&options)?;
        if !plates.contains(&1) {
            return Err(Error::Refused("This sliced 3MF has no sliced plate 1, and Print cannot print another plate yet. Move the parts to plate 1, slice it, and export the file again.".into()));
        }
        output::sliced(&input, OutputKind::ThreeMf, &model, plates.len())
            .map(Some)
            .map_err(Error::Refused)
    })
    .await
    .map_err(|_| Error::Failed("Cannot read the sliced file. Prepare it again.".into()))?
}
