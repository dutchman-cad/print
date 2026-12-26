### Command line and install

- `dutchman-print init` can set up CuraEngine for OctoPrint, Moonraker, Snapmaker U1, Duet, and
  Repetier-Server printers. It asks for the definition and settings files, or takes them with
  `--definition` and `--settings`, and names the nozzle line to add to the Cura start G-code.
- `init --add` writes a new `[slicers.<name>]` table when a printer needs a slicer that the
  file's named tables do not cover, or other Cura files. It refuses when that would change which
  slicer another printer uses.
