### Command line and install

- Queue an already sliced file for identical printers: `queue add part.gcode --printer mini --target
  any`. Nozzle, bed, plate, filament, and firmware must be known and the same, or the refusal names
  what is missing; set the new `setup`, `plate_type`, and `nozzle_type` where a printer cannot report it.
- Each printer prepares and checks the file again, and starts only with your own confirmation. A
  file that names no printer model stays with its printer.
- A job that the queue prepares for another printer now has its own preview image.
