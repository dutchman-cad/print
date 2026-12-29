# Dutchman Print

Dutchman Print is a local companion that prepares and sends print jobs from
[SolidCraft](https://github.com/tangency-labs/solidcraft) through an open job API.
It slices with your own PrusaSlicer or OrcaSlicer, installed separately, or prints files that are already sliced.

Tested against simulated printers. Work through the [hardware checklist](docs/hardware-checklist.md)
before you rely on a printer.

## Features

- Open it like any other app and add your printer on its page, or use it from the command line.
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

Download the installer for your computer from the
[releases page](https://github.com/dutchman-cad/print/releases), then double-click **Dutchman Print**.
Its page opens in your browser with a simulated printer. **Try a demo print** runs a whole print on
it, without a printer or a slicer. `VERSION` stands for the release number, such as `0.1.0`.

| Computer | Installer |
| --- | --- |
| Windows, Intel or AMD | `dutchman-print-VERSION-x86_64-pc-windows-msvc-setup.exe` |
| Mac, Apple silicon and Intel, macOS 11 or newer | `dutchman-print-VERSION-macos-universal.dmg` |
| Debian 12, Ubuntu 24.04, or newer, Intel or AMD | `dutchman-print_VERSION_amd64.deb` |
| Debian 12, Ubuntu 24.04, or newer, 64-bit ARM | `dutchman-print_VERSION_arm64.deb` |
| Other Linux, Intel or AMD | `dutchman-print-VERSION-x86_64.AppImage` |
| Other Linux, 64-bit ARM | `dutchman-print-VERSION-aarch64.AppImage` |

macOS and Windows may ask before they open it the first time. Leave the system's protection
switched on; the steps below allow only Dutchman Print.

### Windows app

1. Open the setup file. If "Windows protected your PC" appears, choose More info, then Run anyway.
2. Follow the pages. It installs for your account only and needs no administrator.
3. Leave "Open Dutchman Print now" checked, or open it later from the Start menu.

On Windows 11 PCs where Smart App Control is on, it can block the setup and cannot allow a single
file. Leave it on and use Print on another computer. To remove Print, use Settings > Apps >
Installed apps; your jobs and settings stay.

### Mac app

1. Open the disk image and drag Dutchman Print to Applications.
2. Open it from Applications. If macOS says it was not opened, choose Done, not Move to Trash.
3. Open System Settings > Privacy & Security, scroll to Security, and choose Open Anyway next to
   the line about Dutchman Print. You need this once for each version.

To remove Print, quit it on its page, then move it to the Trash; your jobs and settings stay.

### Linux app

Debian and Ubuntu: run `sudo apt install ./dutchman-print_VERSION_amd64.deb` in the download folder,
then open Dutchman Print from your applications.

AppImage: allow it to run in the file's properties, or with `chmod +x`, then double-click it. It
needs glibc 2.36 or newer, like the [command line program](#linux).

### Update the app

Install the new version over the old one; the Windows setup asks before it closes Print. Your
settings, jobs, and history stay.

## Install the command line program

The installers for Windows and Debian also bring the `dutchman-print` command. For a server, a
script, or a computer without a desktop, use an archive instead.

Download two files from the releases page:
the archive for your computer, and the file with the same name plus `.sha256`.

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

Each archive holds one folder with the command line program, the program behind the app's icon,
this README, the changelog for that version, and the license files. The `.sha256` check finds a damaged or incomplete download. It does not
prove who made the file, so download only from the releases page.

**The programs are not signed**, so macOS and Windows may block them the first time. The steps
below allow this one file. Leave the system's protection switched on.

### Linux

The programs are built on Debian 12 and need glibc 2.36 or newer. Check yours with
`ldd --version`; the first line ends with the version.

- New enough: Debian 12, Ubuntu 24.04, Fedora 37, RHEL 10, and anything newer.
- Too old: Debian 11, Ubuntu 22.04, and RHEL 9. Print may stop there with
  "version GLIBC_… not found".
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
- **A window opens and closes at once:** `dutchman-print.exe` is for the command line. Run it from
  PowerShell as above, or double-click `dutchman-print-app.exe` for the app.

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

**With the app:**

1. Open Dutchman Print. **Try a demo print** shows how a print runs.
2. Choose **Add a printer**, then **Find printers on my network** or **Enter it myself**.
   The form says where to find each key or password on the printer.
3. Choose **Check the connection**, then **Save printer**. The page comes back with your printer.

The form sets up printers for files that are already sliced. To slice with Print, add your slicer
with `init`, as below. [Open the app](docs/print.md#open-the-app) says where Print keeps your files.

**On the command line:**

1. [Install](#install-the-command-line-program) Print, then check that `dutchman-print --version` answers.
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
