### Slicing

- Prepare 3MF and STL files with your own PrusaSlicer, OrcaSlicer, or CuraEngine, installed
  separately. Print shows time and filament estimates, and a preview when the file has one.
- Print files that are already sliced: G-code, binary G-code on PrusaLink printers, and sliced 3MF
  files on Bambu Lab printers. They need no slicer on this computer. See
  [Already sliced files](https://github.com/dutchman-cad/print/blob/main/docs/print.md#already-sliced-files).
- An already sliced file that names another printer model is refused, and the question before Start
  says what Print could not compare.
- Set a printer's [build volume](https://github.com/dutchman-cad/print/blob/main/docs/print.md#build-volume) to refuse files that extrude
  outside it.
- The Upload button in PrusaSlicer and OrcaSlicer can send a sliced file to Print, where it waits for
  your review. It never starts a print. This is off by default, and not tried with a real slicer
  yet. See [Upload from a slicer](https://github.com/dutchman-cad/print/blob/main/docs/print.md#upload-from-a-slicer).
