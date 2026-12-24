### Command line and install

- Let the Upload button in PrusaSlicer and OrcaSlicer send a sliced file to `serve`, where it waits
  for review. Turn it on with `[slicer_upload]` and one key per printer. An upload never starts a
  print: "Upload and Print" is refused with a message. Not tried with a real slicer yet.
  Find the job with `dutchman-print jobs`; a sliced `.gcode.3mf` must hold one plate.
