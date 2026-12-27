# Dutchman Print

Dutchman Print is a local companion that prepares and sends print jobs from
[SolidCraft](https://github.com/tangency-labs/solidcraft) through an open job API.
It slices with your own PrusaSlicer or OrcaSlicer, installed separately.

Not released yet. Tested against simulated printers.

## Features

- Diagnose config, slicers, printers and the local service with `dutchman-print doctor`;
  export an anonymized [bug report](docs/print.md#when-something-doesnt-work).

| Feature | Availability |
|---|---|
| Phone messages | ntfy, Discord, Slack, Telegram and webhooks; a test command, quiet hours in local time and optional preview pictures; not tried with the real services yet. |


- [Place several parts on one plate](docs/print.md#several-parts-on-one-plate), with repeated models, keep-outs, and an offline SVG preview (real slicer validation pending).
| Feature | Status |
|---|---|
| [Filament slots](docs/print.md#filament-slots), sliced-file matching and explicit per-job mapping | Not confirmed on a real Bambu printer yet |
- Give wall screens and helpers [view, queue, or operate access](docs/print.md#who-may-do-what),
  optionally limited to selected printers.

- Integrate with a [machine-readable OpenAPI description](docs/openapi.json),
  [Python and JavaScript clients and six examples](clients/README.md); simulated-service tests check their contracts.
- Prepare and estimate jobs from 3MF or STL files with separately installed slicers, or print
  [files that are already sliced](docs/print.md#already-sliced-files).
- See the [filament slots](docs/print.md#filament-slots) a printer reports, such as AMS trays.
- Take files from a slicer's own [Upload button](docs/print.md#upload-from-a-slicer), then find and
  start them with `dutchman-print jobs` and the queue. Off by default, and not tried with a real
  slicer yet.
- View a configured printer [camera picture](docs/print.md#camera) through the API or save it
  with the `camera` command. A picture never acknowledges bed clearance.
- Review and confirm each machine action, with a bed check before every start.
  Only one Start per printer runs at a time; Stop never waits for it.
- Watch the whole farm in a browser on a phone, a tablet, or a wide screen: the read-only
  [farm page](docs/print.md#farm-page) shows printers, progress, the queue, and recent history.
- Track [filament left](docs/print.md#filament-left) on person-maintained spools and printer slots;
  reviews warn about shortages and material differences, and finished history deducts use once.

- Optionally keep private model copies and [print something again](docs/print.md#print-something-again)
  from history with a new review and fresh confirmations.
- Keep persistent print history and bed-clear acknowledgements; filter them through
  `dutchman-print history` or the [history API](docs/print-api.md#print-history).
  History failures are logged, and slow history writes never hold up printer actions.

- Watch the farm in a [read-only terminal view](docs/print.md#terminal-watch-and-shell-tools),
  with plain output for screen readers, script exit conditions, shell completions, and a manual page.
- Track advisory [printer care](docs/farm.md#printer-care) by print hours, elapsed days,
  or estimated filament grams, with per-printer reminders and a completion log.

- Compare outcomes, busy time, and estimates with [`stats`](docs/print.md#statistics), export CSV,
  keep lifetime totals, and enable private Prometheus metrics when needed.
- Track multi-part [projects](docs/farm.md#projects) with wanted and completed counts,
  file revision checks, and preparation into the ordinary queue without starting a print.

## First run

1. Build `dutchman-print` (see [Build from source](#build-from-source)) and put it on `PATH`.
2. Write a config for your printer. `init` asks for the printer type, its address, any
   key, password, or access code, and the slicer (PrusaSlicer, OrcaSlicer, CuraEngine, or
   none if you only add files that are already sliced), then writes a private config file.
   It contacts nothing unless you ask it to look for printers on your network, or to read a
   Bambu printer's certificate.

   ```sh
   dutchman-print init
   ```

   For each further printer, run `dutchman-print init --add`.

   Don't know the address? Answer yes when `init` offers to look for printers, or run
   `dutchman-print find` first: it lists OctoPrint and Moonraker printers that
   [announce themselves](docs/print.md#find-printers-on-your-network), with the `init` command
   for each. `find --identify` also looks for PrusaLink and Duet printers (tested with simulated
   devices only). For other printers, use the address on the printer's screen.

3. Run `dutchman-print config-check` to check the file without contacting anything, then check
   that Print can read the printer:

   ```sh
   dutchman-print printers
   ```

4. Start the job API for the [SolidCraft plugin](https://github.com/dutchman-cad/plugins):

   ```sh
   dutchman-print serve
   ```

   To keep it running in the background, `dutchman-print service-file` writes a
   [service file](docs/print.md#background-service-file) for Linux, macOS, or Windows.

Choose `simulated` in step 2 to try Print without a printer.

CLI automation: see the [exit code table](docs/print.md#exit-codes) (0 success,
1 runtime failure, 2 argument parsing error).

## Printers

| Printer or software | `kind` | Status | Control |
| --- | --- | --- | --- |
| Simulated printers | `simulated` | Built in, for trying the API; can simulate an offline or faulty printer, an outside job, failing jobs, and a bed sensor | Start, pause, resume, cancel, Stop |
| Prusa printers with PrusaLink | `prusalink` | Simulated only | Start, pause, resume, cancel, Stop |
| OctoPrint | `octoprint` | Simulated only | Start, pause, resume, cancel, Stop |
| Klipper with Moonraker | `moonraker` | Simulated only | Start, pause, resume, cancel, Stop |
| Duet (RepRapFirmware, standalone) | `duet` | Simulated only | Start, pause, resume, cancel, Stop |
| Duet with SBC (Duet Software Framework) | `duet-sbc` | Simulated only | Start, pause, resume, cancel, Stop |
| Snapmaker U1 | `snapmaker-u1` | Simulated only | Start, pause, resume, cancel, Stop (single-tool jobs) |
| Elegoo resin printers (SDCP) | `elegoo-sdcp`, `profile = "resin"` | Simulated only | Monitoring and Stop; Print can't start resin jobs, which come from a resin slicer |
| Elegoo Centauri Carbon | `elegoo-sdcp`, `profile = "centauri"` | Simulated only | Monitoring only |
| Snapmaker 2.0 (A150, A250, A350) | `snapmaker-2` | Simulated only | Monitoring only; the connection is approved on the touchscreen |
| Snapmaker J1 and Artisan (SACP) | `snapmaker-j1` | Simulated only | Monitoring only: installed modules and firmware, never print state |
| Repetier-Server | `repetier` | Simulated only | Start, cancel of jobs Print started, and clear; pause, resume, and printer Stop are refused |
| Bambu Lab in LAN mode | `bambu` | Simulated only | Monitoring; control is experimental and off unless `lan_control = true` |

The API reports each printer's supported actions in `controls`; bed clear is available
wherever Start is. Moonraker and U1 include resume only after `resume_commissioned = true`.

Every machine action needs a confirmation the server issues for that printer and job, and
a person who has checked the bed. [docs/print.md](docs/print.md) describes each kind's
setup and what still needs checking on real hardware.
When a command fails, Print says whether nothing reached the printer or the outcome is
uncertain, and never resends it; [Stop: read this first](docs/print.md#stop-read-this-first)
says what to do in each case.

Tried it on a real printer, or hit a problem? [Open an issue](https://github.com/dutchman-cad/print/issues/new/choose) using one of the forms.

`dutchman-print jobs` lists the files the running service has prepared and not started; see
[Find and start a waiting job](docs/print.md#find-and-start-a-waiting-job).

Print farms can keep a persistent FIFO job queue, review suitable idle printers,
and dispatch each job with a fresh human confirmation. One upload can queue up to
100 copies of a part. Queue commands support adding,
listing, moving, removing, proposing, and dispatching jobs, as readable text or `--json`. Attempted dispatches
reserve their printers until their entries leave the queue. See
[Print farm queue](docs/print.md#print-farm-queue), or follow the
[print farm guide](docs/farm.md).

The service can also run a program of yours when a print ends or a printer needs
attention; see [Notifications](docs/print.md#notifications).

## Build from source

Use Rust 1.89 or newer:

```sh
git clone https://github.com/dutchman-cad/print.git
cd print
cargo build --release --locked
cargo test --workspace --locked
```

The executable is `target/release/dutchman-print` (`.exe` on Windows). Put it on `PATH`
or beside an installed `dutchman` command. `dutchman printers` and `dutchman print`
dispatch to `dutchman-print` when `dutchman` is installed.

## Quick start

Save this as `config.toml`:

```toml
[backend]
kind = "simulated"

[[printers]]
id = "workbench"
name = "Workbench demo"
model = "Example printer"
```

Config mistakes report the printer, field, and correction before any printer connection.
The [guide](docs/print.md) explains each setting.

On Unix, make it private with `chmod 600 config.toml`. List the simulated printer or
start the local job API:

```sh
dutchman-print --config config.toml printers
dutchman-print --config config.toml serve --listen 127.0.0.1:8730 --data-dir private-jobs
```

The simulated backend contacts no printers and needs no slicer by default.
See the [print farm guide](docs/farm.md) for running several printers, the
[companion guide](docs/print.md) for preparing jobs, slicing, and backend setup,
and the [job API v1 specification](docs/print-api.md) for clients.
The SolidCraft plugin lives in [dutchman-cad/plugins](https://github.com/dutchman-cad/plugins).

| File tools | Command |
|---|---|
| Inspect sliced file metadata, linear movement and warnings without a printer | `dutchman-print inspect FILE` (`--json`, `--layers`, or two files to compare) |

| Optional farm integration | Status |
|---|---|
| [Home Assistant and MQTT](docs/print.md#home-assistant-and-mqtt) | Sends printer status to a broker, off by default; not tried with a real broker yet |

`queue plan` shows estimated finish times; `--suggest` compares an order without moving jobs.

Optional cost estimates in `check --prepare --json` name missing measurements and prices.

## Licence

Licensed under the [Apache License, Version 2.0](LICENSE).
