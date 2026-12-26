### Command line and install

- CuraEngine now works with OctoPrint, Moonraker, Snapmaker U1, Duet, and Repetier-Server
  printers. These printers need no preset names; a config that sets one is refused and points to
  `definition` and `settings`. The sliced G-code must state its nozzle diameter, which takes one
  line in the Cura start G-code.
- A job prepared with CuraEngine must be prepared again after its definition or settings files
  change, and the queue offers it only to printers that use the same files.
