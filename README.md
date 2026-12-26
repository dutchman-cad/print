# Dutchman Print

Dutchman Print is a local companion that prepares and sends print jobs from
[SolidCraft](https://github.com/tangency-labs/solidcraft) through an open job API.
It slices with your own PrusaSlicer or OrcaSlicer, installed separately.

Tested against simulated printers. Work through the [hardware checklist](docs/hardware-checklist.md)
before you rely on a printer.

## Features

- Prepare and estimate jobs from 3MF or STL files with separately installed slicers, or print
  [files that are already sliced](docs/print.md#already-sliced-files).
- Take files from a slicer's own [Upload button](docs/print.md#upload-from-a-slicer), then find and
  start them with `dutchman-print jobs` and the queue. Off by default, and not tried with a real
  slicer yet.
- Review and confirm each machine action, with a bed check before every start.
  Only one Start per printer runs at a time; Stop never waits for it.
- Watch the whole farm in a browser on a phone, a tablet, or a wide screen: the read-only
  [farm page](docs/print.md#farm-page) shows printers, progress, the queue, and recent history.
- Keep persistent print history and bed-clear acknowledgements; filter them through
  `dutchman-print history` or the [history API](docs/print-api.md#print-history).
  History failures are logged, and slow history writes never hold up printer actions.

## Install

Download two files from the [releases page](https://github.com/dutchman-cad/print/releases):
the archive for your computer, and the file with the same name plus `.sha256`.
`VERSION` stands for the release number, such as `0.1.0`.

| Computer | Archive |
| --- | --- |
| Linux, Intel or AMD | `dutchman-print-VERSION-x86_64-unknown-linux-gnu.tar.gz` |
| Linux, 64-bit ARM | `dutchman-print-VERSION-aarch64-unknown-linux-gnu.tar.gz` |
| Mac, Apple silicon | `dutchman-print-VERSION-aarch64-apple-darwin.tar.gz` |
| Mac, Intel | `dutchman-print-VERSION-x86_64-apple-darwin.tar.gz` |
| Windows, Intel or AMD | `dutchman-print-VERSION-x86_64-pc-windows-msvc.zip` |

To see which computer you have:

- **Linux:** run `uname -m`. `x86_64` is Intel or AMD; `aarch64` is 64-bit ARM. There is no
  32-bit build.
- **Mac:** choose Apple menu > About This Mac. "Chip: Apple M…" is Apple silicon;
  "Processor: … Intel …" is Intel.
- **Windows:** open Settings > System > About and read "System type". "x64-based processor" is
  Intel or AMD. There is no build for an "ARM-based processor", and the Intel one has not been
  tried there.

Each archive holds one folder with the program, this README, the changelog for that version,
and the license files. The `.sha256` check finds a damaged or incomplete download. It does not
prove who made the file, so download only from the releases page.

Packages for Homebrew, winget, Scoop, and Arch Linux come with a later release.

**The programs are not signed**, so macOS and Windows may block them the first time. The steps
below allow this one file. Leave the system's protection switched on.

### Linux

The programs are built on Debian 12 and need glibc 2.36 or newer. Check yours with
`ldd --version`; the first line ends with the version.

- New enough: Debian 12, Ubuntu 24.04, Fedora 37, RHEL 10, and anything newer.
- Too old: Debian 11, Ubuntu 22.04, and RHEL 9. Print may stop there with
  ``version `GLIBC_…' not found``.
- Alpine and other musl systems have no glibc, so the program does not start.

If your glibc is too old, [build from source](#build-from-source) instead.

Set `name` to your archive without `.tar.gz`, then run the rest in the download folder:

```sh
name=dutchman-print-VERSION-x86_64-unknown-linux-gnu
sha256sum -c "$name.tar.gz.sha256"
```

It must say `OK`. If it says `FAILED`, delete both files and download them again. Then unpack
and install:

```sh
tar -xzf "$name.tar.gz"
mkdir -p ~/.local/bin
mv "$name/dutchman-print" ~/.local/bin/
dutchman-print --version
```

If the shell cannot find `dutchman-print`, add this line to `~/.profile`, then log out and in:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

### macOS

Set `name` to your archive without `.tar.gz`, then run the rest in the download folder:

```sh
name=dutchman-print-VERSION-aarch64-apple-darwin
shasum -a 256 -c "$name.tar.gz.sha256"
```

It must say `OK`. If it says `FAILED`, delete both files and download them again. If the archive
is missing and there is a `.tar` file instead, Safari unpacked it: download it again after
turning off "Open 'safe' files after downloading" in Safari's General settings. Then unpack
and install:

```sh
tar -xzf "$name.tar.gz"
mkdir -p ~/.local/bin
mv "$name/dutchman-print" ~/.local/bin/
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
```

Open a new Terminal window and run `dutchman-print --version`.

macOS may say that "dutchman-print" was not opened because Apple could not verify it, or that
the developer cannot be verified. To allow this file, once its checksum said `OK`:

1. Close the message with Done or Cancel, not Move to Trash.
2. Open System Settings > Privacy & Security and scroll to Security.
3. Next to the line about "dutchman-print", choose Open Anyway and confirm.
4. Run `dutchman-print --version` again. If macOS asks once more, choose Open Anyway or Open.

### Windows

In PowerShell, set `$name` to your archive without `.zip`, then run the rest in the download folder:

```powershell
$name = "dutchman-print-VERSION-x86_64-pc-windows-msvc"
(Get-FileHash "$name.zip").Hash -eq (-split (Get-Content "$name.zip.sha256"))[0]
```

It must say `True`. If it says `False`, delete both files and download them again. Then unpack
and install:

```powershell
$folder = "$env:LOCALAPPDATA\Programs\dutchman-print"
Expand-Archive "$name.zip" -DestinationPath . -Force
New-Item -ItemType Directory -Force $folder
Move-Item "$name\dutchman-print.exe" $folder -Force
& "$folder\dutchman-print.exe" --version
```

To put it on `PATH`, search the Start menu for "Edit environment variables for your account",
select `Path`, choose Edit, then New, and enter `%LOCALAPPDATA%\Programs\dutchman-print`.
Open a new PowerShell window and run `dutchman-print --version`.

- **"Windows protected your PC":** the message names an unknown publisher. Once the checksum said
  `True`, choose More info, then Run anyway. Or allow only this file from PowerShell:
  `Unblock-File "$env:LOCALAPPDATA\Programs\dutchman-print\dutchman-print.exe"`.
- **Smart App Control:** on Windows 11 PCs where it is on, it can block unsigned programs and
  cannot allow a single file. Leave it on and run Print on another computer.
- **A window opens and closes at once:** Print is a command-line program, so a double-click shows
  nothing. Run it from PowerShell as above.

### With Dutchman

`dutchman printers` and `dutchman print` run `dutchman-print` when it is on `PATH` or in the
same folder as `dutchman`.

### Update

1. If `serve` is running, press Ctrl-C in its window, or stop it through your service manager.
   Wait until it exits, up to six seconds. This does not stop a print; see
   [service shutdown](docs/print.md#service-shutdown).
2. Download, check, and unpack the new archive as above. The same `mv` or `Move-Item` command
   replaces the old program.
3. Run `dutchman-print --version`, then start `serve` with the same options as before.

macOS or Windows may ask you to allow the new file. Your settings and data are not in the
program's folder, so they stay. Without `--data-dir`, `serve` keeps jobs and history in the
system's temporary folder, which the system may empty; choose a
[data folder](docs/print.md#server-settings-and-hardening) to keep them.

## First run

1. [Install](#install) Print, then check that `dutchman-print --version` answers.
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

Build Print yourself if no archive fits your computer, or to change it. Use Rust 1.89 or newer:

```sh
git clone https://github.com/dutchman-cad/print.git
cd print
cargo build --release --locked
cargo test --workspace --locked
```

The executable is `target/release/dutchman-print` (`.exe` on Windows). Move it to a folder on
`PATH`, as in [Install](#install).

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

## Licence

Licensed under the [Apache License, Version 2.0](LICENSE).
