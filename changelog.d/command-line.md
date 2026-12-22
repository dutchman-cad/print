### Command line

- `dutchman-print init` asks for your printer's details and writes a private configuration file
  without contacting the printer.
- Prepare 3MF files with your own PrusaSlicer, OrcaSlicer, or CuraEngine, installed separately.
  Print shows time and filament estimates and a preview when the slicer provides them.
- `dutchman-print check <printer>` is a read-only first test: it reads status twice and times it.
- Run Print as a local service to use it from SolidCraft or your own programs. See the
  [job API](https://github.com/dutchman-cad/print/blob/main/docs/print-api.md).
- Scripts can ask for JSON output and rely on [exit codes](https://github.com/dutchman-cad/print/blob/main/docs/print.md#exit-codes).
- Downloads for Linux, macOS, and Windows include license files and SHA-256 checksums.
