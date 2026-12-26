### Command line

- `dutchman-print init` asks for your printer's details and writes a private configuration file.
  It lists your PrusaSlicer or OrcaSlicer presets to choose from, hides keys and passwords as you
  type, and adds more printers with `--add`.
- `dutchman-print find` lists OctoPrint and Moonraker printers that announce themselves on your
  network. With `--identify` it also looks for PrusaLink and Duet printers. See
  [Find printers on your network](https://github.com/dutchman-cad/print/blob/main/docs/print.md#find-printers-on-your-network).
- `dutchman-print config-check` checks the configuration without contacting a printer, and
  `dutchman-print check <printer>` is a read-only first test of the printer itself.
- `dutchman-print serve` runs Print as a local service, for SolidCraft or your own programs. See the
  [job API](https://github.com/dutchman-cad/print/blob/main/docs/print-api.md). `service-file` writes the systemd, launchd, or
  Windows task file that keeps it running in the background.
- The [farm page](https://github.com/dutchman-cad/print/blob/main/docs/print.md#farm-page) shows printers, progress, the queue, and recent
  prints in a browser. It only shows; it cannot change anything.
- Print can run a program of yours when a print finishes, fails, or is stopped, or when a printer
  needs attention. See [Notifications](https://github.com/dutchman-cad/print/blob/main/docs/print.md#notifications).
- Scripts can ask for JSON output and rely on [exit codes](https://github.com/dutchman-cad/print/blob/main/docs/print.md#exit-codes).
- Downloads for Linux, macOS, and Windows include license files and SHA-256 checksums. The programs
  are not signed, so macOS and Windows may ask before the first start.
