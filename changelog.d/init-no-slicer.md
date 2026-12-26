### Command line and install

- `dutchman-print init` and `init --add` can set up a printer that needs no slicer on this
  computer: answer `none` to the slicer question, or give `--slicer none`. It writes
  `slicer = "none"`, asks for no presets, and ends by showing how to add an already sliced file.
- On a terminal, `init` now asks PrusaLink and Bambu users whether to use the slicer or none. An
  empty answer keeps the slicer.
