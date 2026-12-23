### Command line and install

- Print a file that is already sliced: text `.gcode` on PrusaLink, OctoPrint, Moonraker, Snapmaker U1,
  Duet, and Repetier-Server printers, and a sliced 3MF on Bambu printers. No slicer is needed; set
  `slicer = "none"` for a printer that never uses one.
- Show in the estimate and the Start question what Print has not compared an already sliced file
  with, and whether the printer model that the file names matches.
- Queue an already sliced file only for the printer it was added for.
