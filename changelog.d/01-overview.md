### Command line and install

- Dutchman Print prepares and sends print jobs from SolidCraft to your own printers. Use it
  from the command line, or run it as a local service with a job API.
- Printer support has been tested only against simulated printers. Before relying on a real
  one, work through `docs/hardware-checklist.md`.
- `dutchman-print init` asks for your printer's details and writes a private configuration file
  without contacting the printer. It replaces an existing file only with `--force`.
- Simulated printers let you try everything without hardware, including an offline printer, a
  fault, a job started elsewhere, a failing job, and a bed sensor.
- Building from source needs Rust 1.89 or newer.
