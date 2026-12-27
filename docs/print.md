# Dutchman Print

See the [JSON report reference](json.md) for printer, job, history, confirmation,
and queue field tables.
Running several printers? Start with the [print farm guide](farm.md).

Dutchman Print is a local print companion for SolidCraft and a standalone command line.
A backend prepares 3MF and STL files, takes [files that are already sliced](#already-sliced-files),
estimates jobs, and controls printers. The included
`simulated` backend is a demo: it contacts no printers and can optionally run a local slicer.
The `printers` backend supports individually configured local PrusaLink, OctoPrint, Moonraker (Klipper),
Snapmaker U1, Duet (standalone or with Duet Software Framework), Repetier-Server, and Bambu printers, and monitors Elegoo printers
that speak SDCP and Snapmaker 2.0, J1, and Artisan printers.

Build `dutchman-print` from this checkout with Rust 1.89 or newer:

```sh
cargo build --locked -p dutchman-print
```

It is not released yet; testing uses simulated printers. Put the executable beside
`dutchman` or on `PATH` to use `dutchman printers` and `dutchman print`.
Before relying on a printer, work through the [hardware checklist](hardware-checklist.md).

Status reads for every network printer have a four-second deadline, including silent
connections and incomplete responses. Bambu one-shot worker cleanup shares that budget.
HTTP backends report an unavailable read (shown as `offline` by the printer list);
monitoring backends return `offline` with a detail when no fresh telemetry arrives.
Background reconnects do not extend the status read deadline.

## When something doesn't work

Start with the `doctor` command, `dutchman-print doctor`. It combines config, computer, slicer, printer and
local service checks and prints what to fix first. It reads status only: it never
uploads a file or sends Start, Stop, Cancel, Pause, Resume or a bed acknowledgement.
It does not restore, repair or lock saved job state. Keep the service running so
Stop and Cancel remain available while investigating a problem.

```sh
dutchman-print --config config.toml doctor
dutchman-print --config config.toml doctor --json
dutchman-print --config config.toml doctor --slice
dutchman-print --config config.toml doctor --report doctor.txt
```

Each check has a name, a result (`fine`, `look_at_this`, or `broken` in JSON), one
sentence, and one next step. Fix the first broken check before later symptoms;
when none is broken, the first incomplete check is shown. Exit status is 1 for a
broken check or an operational failure, 0 when none is known broken (incomplete
checks still need attention), and 2 for invalid arguments, as in [Exit codes](#exit-codes).
`--json` prints a single report even when broken checks produce exit status 1.

Subjects always use stand-ins, in config order: `printer-1`, `printer-2`, and
`slicer-1`, `slicer-2` (the single `[slicer]`, otherwise named slicers in sorted
order). `config-file`, `data-folder`, and `service-log` name local files. Stand-ins
stay the same throughout the report. Raw addresses, names, serials, credentials,
user names, folder names, process output, status details and log text are omitted.
Use `config-check --slicer` locally to identify a particular preset or file. Slicer
items follow that command's check order; they are labeled `slicer-item-1` onward.

Doctor checks config validity and Unix private file modes, data folder access and
available space (256 MiB minimum, not a slicing capacity estimate; a data folder that
does not exist yet is fine, Print makes it when it is first needed), a clock between
2024 and 2100, time zone availability, lock holders on Linux, files previously put
aside as damaged, and the command's version. It makes no write probe. Off Unix,
account access and free space need the operating system's tools. Linux lock checks
only see the current process namespace and are a snapshot, never permission to
remove a lock; one held by Dutchman Print itself is fine. Doctor also reads `care.json`
with an 8 MiB cap and validates its tasks, totals and completion log without taking
care or history locks. A missing care file is fine. Damage or an unreadable file is
reported as `data-folder.care`; doctor never repairs, renames or changes it. Doctor also checks `statistics.json` (16 MiB), `spools.json` (4 MiB),
`mqtt-discovery.json` (1 MiB), and up to 1,024 message position, rate, and result files
(1 MiB, 4 KiB, and 6 bytes respectively). It reports a statistics recovery marker
as incomplete coverage. It never repairs these files or copies their contents or
message destination identifiers into a report. Doctor also checks result journals (32 MiB each), up to 1,024 inbox records (2 MiB each), and configured access password files without changing them or displaying their contents. Roles are stored in the config; changing a password file does not revoke a running service's cached access. Restart after reviewing access changes. Other saved job files are not opened. Inspection's `printers.file_setup` configuration is
validated by the same config check, including nozzle diameter and material limits.

Slicer checks use preparation's discovery and preset lookup, and start each
configured executable with `--version` (CuraEngine: `help`), with a three-second
limit and 64 KiB output cap. Only a short dotted version following a known product name is shown, after checking
configured private values, including MQTT credentials and message tokens;
when MQTT or messages use credential files, version text is withheld without opening
those files. Other output is withheld because wrappers can print private
paths. Unrecognized version formats need the slicer application. Only `--slice` creates
private scratch folders under `--data-dir`, which it makes if needed, slices a built-in 5 mm
cube for each printer that needs slicing, and removes its scratch folders. Each
cube has a one-minute limit; at most two slicers run at once. No output becomes a
job, and none is uploaded. An interrupted run can leave a `doctor-<id>` scratch
folder; inspect it locally before removing it. Slicer programs can keep their own
application state, just as when invoked directly.

Real printer checks resolve up to eight addresses (two seconds), probe the TCP port
(two seconds), then read normalized backend status twice (four seconds per read).
Printers run independently and concurrently, with no shared command or service
lock. With a configured proxy, direct DNS and TCP checks are skipped and the
protocol check uses that proxy. Environment proxy settings are noted, never copied.
Authentication and unavailable status get advice specific to PrusaLink, OctoPrint,
Moonraker/U1, Duet/SBC, Repetier, Bambu, SDCP, or Snapmaker. A protocol reply does not
independently verify a physical machine's identity. Independent model/serial checks
and printer clock differences are **not supported yet** by the normalized status
interface; compare the printer's screen. The simulator contacts no printers.

`--listen 127.0.0.1:8730` selects the local service port; only loopback addresses
are probed, with a three-second limit. Doctor recognizes the service through
`GET /healthz`, compares its reported version, and notes reported save failures.
It does not send authentication secrets. Detailed ownership of other programs'
ports is **not supported yet**: use the operating system's port viewer. It queries
systemd user services on Linux, launchd on macOS and scheduled tasks on Windows.
Linux can compare an explicit absolute `--config` in the running service's arguments;
environment/default config paths and other platforms' running arguments cannot be
verified yet. Missing service manager access is an incomplete check, not proof
that a foreground service has stopped. macOS disabled overrides and Windows task
runtime state still need the service manager's own tools.

`--log-file PATH` selects a log, or Linux can discover an absolute `--log-file` in
the running service's arguments. Doctor reads only its last 64 KiB and counts up to
4,096 lines by authentication, storage, slicer, connection and other error text.
Counts describe recent log mentions, not confirmed current failures; old and rotated
logs are not searched. Pipes, devices and symbolic links are refused.

### A doctor report for a bug report

Run `dutchman-print doctor --report FILE.txt` to create a **new private text file**
with the complete anonymized checklist; add `--slice` if the problem is slicing.
An existing file or link is never replaced. `--json` can be combined with report
export. Export happens even when checks are broken. No config, model, credential,
raw log or printer reply is copied into the report. Read it before attaching it to
a public issue: the check outcomes and counts can still reveal operational details.
For exact local error text, inspect the config check and log yourself and redact
private information before sharing anything further. Start bug reports with this
report and the steps that failed; see the issue forms.

## Words used here

- **Not sent** means the service knows none of this action's command reached the printer, even if login or status requests did.
- **Nothing was sent** means the same as not sent, including no preliminary Duet pause for Stop, and does not mean the printer is idle or stopped.
- **Uncertain** means a command may have reached the printer but its outcome is not established, so read fresh status; Print never resends it.
- **Unresolved** means the available status or history cannot yet establish the execution's outcome, including after restart.
- **Refused** means a request was rejected; only an explicit not-sent result establishes that no command was sent.
- **Confirmed** means the person approved a reviewed request when describing confirmation, or the printer reported the matching result when describing an outcome such as confirmed Stop.
- **Attempted** means an action reached the point recorded before sending, not proof of delivery or success; an explicit not-sent result can clear a queue attempt mark.
- **Reconcile** means compare the tracked job with fresh printer status and available history to establish what happened, without resending the command.

## Stop: read this first

Run `dutchman-print --config config.toml stop <printer>` to review and confirm
stopping the live job, including work started at the printer or by another program.
`--yes` approves the same fresh confirmation without a prompt. Stop needs no bed
acknowledgement. It is available for a live job in the printing, paused, attention, busy or
error state where the printer's `controls` includes `stop`. The printer has to report which
job it is. If it does not report the job's name, the question says the name is not known.
With no live job, Stop is refused and nothing is sent. An offline printer cannot be read, so
use its own controls. Your confirmation still counts if the same job goes from busy to printing
in the meantime. If another job is running by then, nothing is sent, and you confirm again.
While a Duet is cancelling, simulating, starting or updating, or OctoPrint is copying a file,
there is no print for Stop to act on: the refusal says so, and you use the printer's own controls.

| Printer kind | What Stop does; detailed checks |
|---|---|
| [PrusaLink](#prusalink) | Cancels the live job ID. |
| [OctoPrint](#octoprint) | Cancels the matching origin/file path; another execution of the same file cannot be distinguished. |
| [Moonraker](#moonraker-klipper), [Snapmaker U1](#snapmaker-u1) | Cancels the matching history execution and filename. |
| [Bambu](#bambu-lab-lan-control-experimental) | With `lan_control = true`, stops the matching subtask and start time over MQTT; reconnect never replays a sent command. |
| [Bambu](#bambu-lab-lan-control-experimental), control disabled | Refuses printer Stop while `lan_control = false`, the default. Use the printer's own controls. |
| [Duet](#duet-reprapfirmware-standalone), including DSF | Pauses a running job first and confirms the pause, then sends `M0` for the matching file. An already paused job gets only `M0`. |
| [Elegoo resin](#elegoo-sdcp) | Sends command 130 for the matching task and filename; requires STOPPED for that task. See the linked section for reconnect checks. |
| [Repetier-Server](#repetier-server), [Elegoo Centauri](#elegoo-sdcp), [Snapmaker 2.0, J1 and Artisan](#snapmaker-20-and-j1artisan) | Refuses printer Stop. Use Cancel for tracked Repetier work; stop external work or monitoring-only printers through their own controls. |
| PrusaLink, reconnect | A replacement connection uses the original four-second send budget; expiry sends nothing, and a reconnect in time sends Stop once. |
| Bambu and Elegoo resin, connection failure | A connection refusal, DNS failure or TLS failure before sending reports not sent; status remains offline. |
| Bambu and Elegoo resin, send budget expires first | Reports not sent and sends nothing later, including after reconnect, even while the reply receiver remains alive. |
| Bambu and Elegoo resin, sender wins before expiry | If sending begins before the deadline but no reply establishes delivery, reports uncertain and sends the command only once. |
| [Simulated](#simulated-scenarios) | Ends the simulated live job without contacting a printer. |

A Duet is also paused first during a tool change or a resume. If it does not report paused in
time, as while heating, the message says that the pause was sent and may still take effect:
confirm Stop again once it shows paused, or use the printer's own control.

Requesting and using a Stop or Cancel confirmation each allow four seconds to read live identity.
A timeout sends nothing.
After confirmation, Stop, Cancel of a running job, Pause and Resume each have four seconds to begin sending.
That includes command-lock waits, readiness checks and identity checks.
The deadline limits when sending can begin; it does not guarantee delivery.
Commands are never resent automatically.
After sending, Print waits up to 25 seconds for the printer to report that the job stopped.

Stop takes priority over pending commands, uploads and saves.
Damaged history or unavailable private storage does not block it.
While Stop is pending, that printer cannot Start or accept a bed acknowledgement.

Pressing Stop again while one is pending sends no second command to a job that has already ended.
Each confirmation works once. If the first outcome was uncertain and the job is still live, a new
confirmed Stop is sent again.

| Result | What it means | What to do next |
|---|---|---|
| Explicit “nothing was sent” | This attempt sent no command. It is not recorded as stopped and adds no bed check. | Read fresh status and confirm again. Existing bed-check requirements still apply. If Stop still cannot go out, use the printer's own control. |
| [Uncertain](#words-used-here) outcome, including a failed status read after sending | The command may have reached the printer. A Duet preliminary pause also makes a later Stop failure uncertain. | Inspect the printer and read fresh status. Never assume it stopped or repeat an uncertain command automatically. |
| Confirmed Stop | The printer reported that the matching job stopped. | Inspect the bed and freshly acknowledge it before starting again. |

After an uncertain Stop, inspect the bed and freshly acknowledge it before starting again.
An API error includes `"sent": false` only when the backend reports that nothing was sent.
An absent field leaves sending unknown.
See [queue bed checks](farm.md#stopping) and [staged file cleanup](#stop-a-printer-and-clean-staged-files).

A deadline refusal says:
“Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.”
Read fresh status and confirm again; use the printer's own control if Stop still cannot go out.
Other refusals can mean unsupported control, missing or changed live identity, or unavailable status.
On PrusaLink, OctoPrint, Moonraker, Duet, Repetier, Bambu and Elegoo SDCP, failing to connect for the command itself
also says nothing was sent, unless part of the same action already went out.
See [timing and refusal details](print-api.md#printer-stop-and-staged-file-cleanup) for confirmation limits, backend checks and cleanup.

If Start reports “The reply to Start was lost”, inspect the printer and read the tracked job to establish what happened.
Never repeat an uncertain Start.
See [Controls and bed clearance](print-api.md#controls) for a Start explicitly refused before sending.
Stopping the service does not stop a print.
See [service shutdown](#service-shutdown) for requests already in flight.

## Config

HTTP printer addresses accept IPv6 literals, for example `url = "http://[fd00::12]:8080"`; Snapmaker HTTP uses an unbracketed `host = "fd00::12"` and a separate `port`.

Choose a file with `--config FILE` or `DUTCHMAN_PRINT_CONFIG`; the option takes precedence.
Print reads only that file. Create it with private permissions (`chmod 600` on Unix).
Group and other permissions are refused before reading, even for the simulator. Backend
credentials belong in private config, never in logs or responses. Parser errors do not echo
config contents. File-open errors identify the selected config file; permission errors
omit local paths. Unsupported backend and slicer kinds are named so you can correct
them. Simulator fault values are not repeated.

```toml
[backend]
kind = "simulated"

[[printers]]
id = "workbench"
name = "Workbench demo"
model = "Example printer"
```

To write this file for one printer, run `dutchman-print init` (see [Commands](#commands)).
Repeat `[[printers]]`, or run `dutchman-print init --add`, to add printers. Leave it out for an empty fleet. Unknown backend kinds
are refused with a list of supported kinds. With `kind = "printers"`, each printer's `kind` must be one
of `prusalink`, `octoprint`, `moonraker`, `snapmaker-u1`, `snapmaker-2`, `snapmaker-j1`,
`duet`, `duet-sbc`, `repetier`, `bambu` or `elegoo-sdcp`; any other kind is refused with that
list. Every printer that can start a job also asks for the bed check.
Config files are limited to 1 MiB and 64 printers.
IDs must be unique, with 1–64 ASCII letters, digits, hyphens, or underscores. Names are
nonempty plain text, at most 256 bytes; model descriptions allow up to 256 bytes without control characters.
Unknown config keys are refused. `backend.kind` is required; `backend.slice` defaults
to false. The optional `[server]` table has `farm_page`, which defaults to true, and `metrics`, which defaults to false;
`farm_page = false` turns off the [farm page](#farm-page).
to false. The optional `[server]` table has one setting, `farm_page`, which defaults to true;
`farm_page = false` turns off the [farm page](#farm-page). The optional `[projects]` table has one
setting, `folder`; see [Projects](#projects).
`printers` and `slicers` default to empty collections; `slicer` is optional.
`slicer_upload` is optional and off by default; see [Upload from a slicer](#upload-from-a-slicer).
Each printer requires `id`, `name`, and `model`. The flags `lan_control`,
`resume_commissioned`, `offline`, and `bed_sensor` default to false;
`ams_mapping` defaults to an empty map. Named slicers are limited to 64.

Without `--config`, the config path is:

| Platform | Path |
|---|---|
| Linux | `$XDG_CONFIG_HOME/dutchman-print/config.toml` when XDG_CONFIG_HOME is absolute, otherwise `~/.config/dutchman-print/config.toml` |
| macOS | `~/Library/Application Support/dutchman-print/config.toml` |
| Windows | `%APPDATA%\dutchman-print\config.toml` |

Config mistakes are refused before printer connections are created. Diagnostics name
the printer ID (or its numbered entry when the ID is absent or malformed), the field,
and a correction. Fix the first reported mistake and run the command again to find the
next one. Field type and unknown-setting errors never quote configured values.
Configured private values of at least six characters reused in diagnostic labels
are redacted. Shorter nonempty private values are redacted only as whole tokens;
letters, digits, and underscores keep adjacent text in the same token, preserving
setting names and ordinary words.
For Bambu, Elegoo SDCP, and monitoring-only Snapmaker printers, the connection
port must be an integer from 1 to 65535; Bambu also checks its FTPS port. HTTP
printers use the port in `url` and ignore separate `port` and `ftps_port` settings.
Host settings for Bambu, Elegoo SDCP, and monitoring-only Snapmaker printers take
a hostname or IP address, without a URL or port. Missing `kind` settings
and malformed `start_profile` tables receive printer-specific correction advice. Bambu `ca_file` problems are reported when Print sets up that
printer's connection.

## Slicer

Install PrusaSlicer, OrcaSlicer or CuraEngine separately and set it up in its own application first.
Dutchman runs its public command line as a separate program; it does not include or link
slicer code. The slicer's AGPL licence stays with that program. CuraEngine also runs only as a user-installed external program.
PrusaLink requires PrusaSlicer and text G-code.

```toml
[backend]
kind = "simulated"
slice = true

[slicer]
kind = "prusaslicer" # or "orcaslicer"
# path = "/path/to/prusa-slicer"
# datadir = "/path/to/PrusaSlicer"
timeout_seconds = 600

[[printers]]
id = "workbench"
name = "Workbench demo"
model = "Example printer"
printer_profile = "Original Prusa MINI & MINI+"
print_profile = "0.20mm QUALITY @MINI"
filament_profile = "Generic PLA"
```

Profile values are names already installed in the slicer, including its system presets
and presets you saved there. Dutchman keeps no profile set. Job options (CLI flags or API
fields) override each printer's corresponding name. Omitted names leave the input project's
settings and slicer defaults in effect. Profile names must contain 1–256 bytes of nonempty
plain text without control characters and cannot start with `-`. This applies to config,
CLI flags, and both API upload forms; refusal says "Profile names can't start with '-'. Choose a name without a leading hyphen."
Job names are metadata only; uploaded files and slicer outputs use companion-built paths.
Unknown slicer kinds are refused with a list of supported kinds.
Configure slicers with `[slicers.<name>]` tables, each containing `kind`, optional `path`,
optional `datadir`, optional Cura `definition` and `settings`, and `timeout_seconds`. Set each printer's `slicer = "<name>"` to choose
one. Without a name, Dutchman selects the only slicer of the required kind: PrusaLink needs
`prusaslicer`, Bambu needs `orcaslicer`. Missing or ambiguous choices are refused.
OctoPrint, Moonraker, Snapmaker U1, Duet, and Repetier-Server accept all three kinds; select a named slicer when more than one is configured.
The simulator with `slice = true` uses the same per-printer selection; a simulated printer
without a kind can use the only configured slicer, or select one explicitly.
`[slicer]` remains a single-slicer shorthand; it cannot be combined with named slicers,
and printers using it omit `slicer`. Without `slice = true`, the simulator keeps its
size-based estimates.

Set `slicer = "none"` on a printer that only prints [already sliced files](#already-sliced-files).
It then needs no slicer and no preset names, and refuses files that still need slicing. A table
named `[slicers.none]` keeps its ordinary meaning.

An explicit `path` takes precedence and disables executable discovery. Otherwise Dutchman
searches each `PATH` directory in order: `prusa-slicer-console`, `prusa-slicer`, then
`PrusaSlicer` for Prusa; `orca-slicer`, then `OrcaSlicer` for Orca (`.exe` on Windows).
It next checks `/usr/bin`, `/usr/local/bin`, and `/opt` on Linux (directly and under the
application name); application bundles under `/Applications` and `~/Applications` on
macOS, including `Original Prusa Drivers`; and the application's folders under Program
Files, Program Files (x86), and LocalAppData on Windows.

Linux discovery then checks `/var/lib/flatpak/exports/bin`, followed by
`~/.local/share/flatpak/exports/bin`. The launcher names are `com.prusa3d.PrusaSlicer` for
Prusa and `io.github.softfever.OrcaSlicer`, then `com.orcaslicer.OrcaSlicer`, for Orca.
Both Orca IDs are public; the newer ID is listed on
[Flathub](https://github.com/flathub/com.orcaslicer.OrcaSlicer).
These exports are executable launcher scripts and receive the same slicer arguments.

**A slicer installed as a Flatpak.** Print finds PrusaSlicer or OrcaSlicer without a `path`, or set
`path` to one of the launchers above. A Flatpak sees only your home folder and removable media, and
PrusaSlicer's launcher reports success even when slicing failed. So when `flatpak` is on PATH, Print
starts the same app with `flatpak run` and shares only the job folder and `datadir` with it. If you
set `path` to a wrapper script of your own, let the script share Print's data folder
(`--filesystem=<folder>`), or set `--data-dir` to a folder below your home folder: the default is in
the temporary folder, which a Flatpak does not see.

For other locations, including AppImages, set `slicer.path` to the executable file.
A missing executable error tells you to set that field. Relative paths use the companion's
working folder. `datadir` selects the slicer's data folder; otherwise the slicer uses its
normal platform folder. Timeout defaults to 600 seconds; set 1–86400 seconds.
When the time runs out, or you press Ctrl-C while `print` is slicing, Linux and macOS also
end the programs a wrapper script started. Windows ends only the program in `slicer.path`.

For CuraEngine, [`init` writes the config](#set-up-curaengine-during-init), or configure the
public command line directly (or a local wrapper):

```toml
[slicer]
kind = "cura"
path = "/path/to/CuraEngine"
definition = "/path/to/printer.def.json"
settings = ["/path/to/material.json", "/path/to/quality.json"]
timeout_seconds = 600

[[printers]]
kind = "octoprint"
id = "workbench"
name = "Workbench printer"
model = "Your commissioned printer model"
url = "https://octoprint.example/printing"
api_key = "REPLACE_WITH_YOUR_OCTOPRINT_USER_OR_APPLICATION_KEY"
# No printer_profile, print_profile, or filament_profile: Cura uses the files above.
```

Cura runs `slice -j <definition> -j <settings> ... -o <output> -l <input>`
in the private job folder. Files are loaded in order; later settings override earlier
ones. Paths resolve from Dutchman's working folder and must name existing files.
At most 32 settings files are accepted. Do not set `datadir` for Cura. Install any inherited
definitions required by your files; [`config-check --slicer`](#commands) names one that is missing.

A printer whose slicer is Cura takes no `printer_profile`, `print_profile`, or
`filament_profile`; the config is refused if one is set, and so is a job that names one. Every
other slicer needs all three on a real printer. For printers that need different Cura files, add
one `[slicers.<name>]` table for each set and choose it with `slicer`.

On a real printer, a prepared job is bound to the `path`, `definition`, and ordered `settings`
paths, and to the content of the definition and settings files. Definitions they inherit and the
extruder definitions they name count too, when found next to the file naming them or in a
`CURA_ENGINE_SEARCH_PATH` folder. If any of these changes, Start is refused: prepare and review
the job again. Together these files may be at most 64 MiB. A change to the engine or wrapper
program itself, or to other files a wrapper reads, is not noticed; prepare again after such a
change. The queue offers a job to another printer only when both use the same `path`,
`definition`, and `settings` paths in the same order.

Preparation for a real printer needs the nozzle diameter in the sliced G-code, and CuraEngine
does not write it. Add this line to `machine_start_gcode` in your Cura files, with the same size as
their `machine_nozzle_size`:

```gcode
; nozzle_diameter = 0.4
```

Without it, preparation is refused. Dutchman compares the line with the printer's nozzle; it
cannot tell whether the line agrees with `machine_nozzle_size`, so change both together. Keep a
separate definition or settings file for each nozzle size. The Snapmaker U1 also needs the G-code
to select its tool, for example `T0`. As with the other slicers, the printer's model, build volume, and
G-code flavor are not compared with the G-code: set `machine_gcode_flavor` and the machine size in
the Cura files for the printer, and check them before the first print.

Without `path`, Dutchman searches for `CuraEngine` on PATH. It does not look inside the Cura
app on macOS; set `path` to use that engine.
The engine or wrapper must accept the submitted 3MF or STL model through `-l`; engine
builds that cannot load 3MF need an STL, or a wrapper that converts the 3MF first.
PrusaLink and Bambu retain their required slicer kinds.
Cura `;TIME:` supplies seconds and `;Filament used:` supplies metres, converted
to mm; `;FLAVOR:` identifies the dialect and supplies no estimate. Missing or invalid
values remain unavailable; filament volume is not interpreted as length.

Orca profile lookup reads JSON preset files' `name` fields below `datadir/user` and
`datadir/system`, in `machine`, `process`, or `filament` subfolders. Without `datadir`, the
root is `$XDG_CONFIG_HOME/OrcaSlicer` (or `~/.config/OrcaSlicer`) on Linux,
`~/Library/Application Support/OrcaSlicer` on macOS, or `%APPDATA%\OrcaSlicer` on Windows.
When the selected Linux executable is named for either Orca Flatpak ID, lookup instead
uses `~/.var/app/<app-id>/config/OrcaSlicer`. An explicit `datadir` still takes precedence.
Missing or ambiguous names report the folders searched. Keep names unique across system
and user presets. Lookup skips symbolic links, searches at most eight folder levels and
20,000 entries, and limits each JSON file to 1 MiB and total JSON reads to 64 MiB per
profile lookup. Preset file paths must not contain semicolons, which Orca uses to separate
settings files. Orca CLI settings files need inherited values resolved. Dutchman follows
`inherits` names, preferring the same vendor or user account, then for a built-in preset
OrcaSlicer's shared filament library (`OrcaFilamentLibrary`), before searching the full
catalog. If a vendor has two parents of one name, the one in the preset's own folder counts. A
built-in file that the vendor's list (`system/<vendor>.json`) leaves out gives way to a listed one
of the same name. Dutchman writes merged settings into the private job folder. Child values override
parent values. Chains are limited to 32 presets; cycles, missing parents, ambiguous
parents and merged settings above 1 MiB produce an error. The 64 MiB read limit includes
inheritance reads. Printer model descriptions, which OrcaSlicer keeps in the same folder as the
printer presets, are not presets and are left out. Profile lookup failures ask you to check names, inheritance and
`slicer.datadir` without printing profile values or searched local directories.

Backends choose plain text G-code or a 3MF containing `Metadata/plate_1.gcode`.
PrusaSlicer runs with binary G-code off. Its G-code can be packaged with an input 3MF, but not with an STL;
Orca receives an export filename relative to `--outputdir` and exports a sliced 3MF, from which plain G-code can also be retained. The simulator
chooses plain G-code. Preparation never starts a print.

### What OrcaSlicer's command line needs

These come from trying OrcaSlicer 2.3.0; its Linux Flatpak calls itself 2.0.0 in the package and
01.10.01.50 in its help.

- **Extruder reset.** It refuses a printer preset with relative extrusion that has no `G92 E0` in
  its layer-change G-code, including its own `Bambu Lab A1 0.4 nozzle`. Print adds `G92 E0` to the
  before-layer-change G-code in the job's copy of such a preset. With relative extrusion the
  command moves nothing. The installed preset stays as it is.
- **G-code of a project.** With a printer preset set, OrcaSlicer takes all printer settings from the
  preset, also the start, end, and layer G-code. Changes to them that are saved only in the project
  are not used. Save them in a printer preset of your own, and use that.
- **Printer presets of your own.** It accepts a print preset for one of these when the preset is
  made for the built-in printer preset that yours is based on. Print tells it which one that is.
- **Print presets without a printer list.** It refuses a print preset that names no printers, such as
  those for the Prusa MK4S, which describe the printer in a condition. Print checks the condition
  and adds the printer to the job's copy. A condition that Print does not know is left to
  OrcaSlicer, which refuses the preset.
- **Its own projects.** It refuses a 3MF project that OrcaSlicer 2.3.0 saved as made by a newer
  version. When it says so, Print runs it once more with `--allow-newer-file=1`, and the
  estimate and the Start question say that this was needed. If a newer slicer did save the
  project, settings that yours does not know may be left out.
- **Several plates.** It slices every plate of a project, and Print uses the first. The estimate
  and the Start question say so. For another plate, export it from OrcaSlicer as a sliced file.
  If a plate has nothing to print, OrcaSlicer refuses to slice them all, so Print has it slice only
  the first plate with parts.
- **Position.** It may move the parts: a single part lands in the middle of the bed, wherever it
  was in the file.
- **Presets that do not fit together.** It refuses a print preset made for another printer, and
  Print says so. It does not refuse a filament preset made for another printer, so check that name.
- **Previews.** It needs a display to draw the plate picture. Without one, as in a service or over
  SSH, it slices normally and the job has no preview.
- **Flatpak.** Print shares the job folder with it, inside or outside your home folder; see
  [a slicer installed as a Flatpak](#slicer) for wrapper scripts.

For a real printer, a failed preparation shows only what to do next, because the slicer's own
output can hold private paths. To see that output, prepare the file with the
[simulator](#slicer) and `slice = true`.

### Models from SolidCraft

SolidCraft's STL and 3MF exports are always in millimetres, also for a design in inches, and Print
passes the file on unchanged.

A 3MF export holds one object for each body, where the body stands in the design. A slicer places
each object on its own, so a body that stands on another one can be moved beside it, set on the
bed, or printed in the air. When objects in a 3MF start at different heights, the estimate and the
Start question name the highest one and its distance from the lowest:

> Object "Post" starts 5 mm above the lowest object in this 3MF. The slicer places each object on
> its own, so it may move them apart, set them on the bed, or print them in the air.

If the bodies belong together, join them, or put them in one component and export the 3MF with
`objects: "component"`, which keeps them as parts of one object. An STL keeps all bodies in place.
Print says nothing when it cannot read the heights exactly: when an object is tilted, when the
project keeps its objects in separate model files, or when the model is over 512 MiB.

This was tried with designs from SolidCraft 0.70.0, OrcaSlicer 2.0.0, and PrusaSlicer 2.9.8, without
a printer. PrusaSlicer crashed on two 3MF files whose parts touch each other; the same designs as an
STL worked. To repeat it with SolidCraft, the OrcaSlicer and PrusaSlicer Flatpaks, and Python 3
installed:

```sh
scripts/try-real-solidcraft-models.sh /path/to/dutchman-print
```

It makes twelve small designs, such as a plate with holes, an assembly, a part in inches, parts far
from the origin or below it, and one that is longer than the bed and must be refused. It slices each as 3MF and STL for a Bambu Lab A1 with OrcaSlicer
and for a Prusa MINI with PrusaSlicer, and measures the G-code: sizes within 0.5 mm, every part
there, on the bed, and not in the air. It contacts no printer, keeps everything in a new folder in
your home folder, and prints the versions it used. Add `orcaslicer` or `prusaslicer`, and then
model names, for a part of it.

### STL files

`print`, `check --prepare`, `queue add`, and both upload forms take an `.stl` as well as a
`.3mf` when a slicer is configured (for the simulator, `backend.slice = true`). Binary and
text STL both work, including binary files whose header starts with `solid`.
PrusaSlicer puts an STL in the middle of the bed. It leaves the parts of a 3MF where the file has
them. PrusaSlicer 2.9.8 leaves out a part that is off the bed, and OrcaSlicer 2.0.0 one that fits on
no plate; neither says so. So for a 3MF, Print compares the parts of the model with those in the
sliced file:

- **From a CAD program.** For PrusaSlicer, the model is put in the middle of the bed of the printer
  preset, and the estimate and the Start question say so. Its parts keep their places next to each
  other. If a part is missing in the sliced file, the job is refused. The error says how many are
  missing; for a real printer it says only what to do.
- **A project that a slicer saved** is not moved. If parts are missing, the estimate and the Start
  question say how many are not printed. If none is left, the job is refused.
- Parts that are switched off in the file do not count.
- If the numbers cannot be compared, the estimate and the Start question say so. With CuraEngine they
  never are.

For this, Print first asks PrusaSlicer for the bed and the number of parts, which takes a few seconds
more for a 3MF. A 3MF without slicer settings, such as a plain export from a slicer, counts as one
from a CAD program.

An STL holds only triangles, so check two things that a 3MF would carry:

- **Units.** An STL has none. Print assumes millimetres and never scales, moves, or turns the
  model. A part exported in inches comes out 25.4 times too small; export it in millimetres.
- **Settings.** All of them come from presets. PrusaSlicer and OrcaSlicer need
  `printer_profile`, `print_profile`, and `filament_profile`, set for the printer or for the
  job. If one is missing, Print names it and refuses before slicing. CuraEngine uses its
  `definition` and `settings` files.

The estimate and the start question repeat this, so whoever approves the job sees it.

Before slicing, Print reads the whole file once. It refuses an STL that has no triangles, a
triangle count that does not match the file length, a coordinate that is not a finite number,
text it cannot read, or a text line over 1,024 bytes. The contents must match the name: an STL
named `.3mf`, or a zip named `.stl`, is refused with the name to use. The upload size limit is
the same as for 3MF.

Bambu printers need a sliced 3MF. OrcaSlicer writes that itself, so an STL works there.
Packaging G-code from PrusaSlicer or CuraEngine into a 3MF needs an input 3MF; making one from
an STL is not supported yet.

With OrcaSlicer 2.3.0, STL and 3MF files were prepared for a Bambu Lab A1, a P1S, and a Klipper
printer, without a printer. STL and 3MF files were also prepared with PrusaSlicer 2.9.8. Preparation
with CuraEngine is tested with a fake slicer only.

### Build volume

A file sliced for a bigger printer can drive the head into the frame. Set the printer's build
volume, and Print refuses a file that extrudes outside it:

```toml
build_volume = [250, 210, 220] # width, depth, and height in mm
```

This is optional and off by default. It counts for already sliced files (text, binary, and the
printed plate of a sliced 3MF) and for files that Print slices itself. The volume starts at X 0, Y 0
unless you say otherwise. A Delta printer usually has its zero in the middle of the bed, so also
give the lowest X and Y of the bed, which are then negative:

```toml
build_volume = [250, 250, 300]
build_volume_origin = [-125, -125]
```

Three more optional settings matter only when a sliced file may go to
[another, identical printer](farm.md#sliced-files-on-several-printers): `plate_type`, the build
plate on the printer as sliced files name it; `nozzle_type`, the kind of nozzle fitted, if the
printer does not report it; and `setup`, your word that printers with the same
name have the same firmware and settings. Each is a name of at most 128 bytes. A sliced file for a
printer with a `filament_profile` also asks you, at Start, to check that this filament is loaded
(not on a Bambu, which reports it).

The height always starts at Z 0. The volume is a box: on a round bed, Print does not notice a move
in the corners, and the estimate says so if zero is inside the bed. `config-check` shows the volume. After changing it, restart Print; a job prepared
before the change is not started, so add the file again.

The refusal names the first such line, with its axis, position, and limit. In a sliced 3MF the line is
counted in the plate's G-code, and in a `.bgcode` file in the text it unpacks to.

**What is compared.** Every `G0`, `G1`, `G2`, and `G3` that extrudes while it moves, from its start to
its end, and for an arc everything in between. Print follows `G90`/`G91`, `M82`/`M83`, `G92`,
`G20`/`G21`, and `G28`. A move may pass a limit by 0.5 mm, but
go below the bed by only 0.1 mm. Up to 1 mm above the bed it may
pass the sides by 10 mm, because many printers prime just outside the bed, for example at Y -3.
The estimate says when a file does. A printer that primes farther out needs a larger volume here.

**What is not compared.**

- Travel moves, and extruding on the spot, such as priming over a waste chute.
- What a macro such as `START_PRINT`, a tool change, or the printer's own homing and filament
  change do. Print cannot see those moves. It takes a macro to leave the coordinates and modes
  as they were, and the position as uncertain until the file gives it again.
- Clips, fans, and other things on the bed, and the size of the print head.

**When Print cannot be sure**, it does not refuse the file. The estimate and the Start question then say
that the file could not be compared with the build volume, with the line and the reason. That happens
with another coordinate system (`G54`, `G10 L2`, `SET_GCODE_OFFSET`), a second print head
(`SET_DUAL_CARRIAGE`, `M605`), loops and conditions (`while`, `if`, `M808`), modes that a Duet brings
back with `M121`, `G18` or `G19` arcs, curves
(`G5`), two commands on one line, a command that cannot be read, an extruding move before the file
gives its position, and a move that is outside only if a macro left the printer where it was.

This is tested with invented files only, not yet with a real printer or files from every slicer.

### Already sliced files

`print`, `check --prepare`, `queue add`, and both upload forms also take a file that a slicer has
already sliced. Print keeps it as it is and runs no slicer. Which file to use depends on the printer:

| Printer kind | File |
|---|---|
| PrusaLink | Text `.gcode`, or binary `.bgcode` |
| OctoPrint, Moonraker, Snapmaker U1, Duet, Repetier-Server | Text `.gcode` |
| Bambu | A sliced `.gcode.3mf` or `.3mf` |
| Elegoo SDCP, Snapmaker 2.0, J1, Artisan | None; Print only monitors these |

```sh
dutchman-print print bracket.gcode --printer workbench
```

No slicer has to be installed. Set `slicer = "none"` for a printer that never needs one;
[`init --slicer none`](#set-up-a-printer-without-a-slicer) writes it for you.

The file passes the same checks as one that Print sliced itself, including the nozzle, the tool on
a Snapmaker U1, and every check before a Bambu Start. Time and filament come from the file's own
comments. Print refuses:

- Binary G-code (`.bgcode`) for a printer that is not PrusaLink. In PrusaSlicer, open
  Preferences, turn off "Use binary G-code when the printer supports it", slice again, and export
  the `.gcode` file.
- A `.bgcode` file that cannot be read in full. The message says why.
- G-code with characters other than plain ASCII outside a comment, such as an `M117` message with
  accents, or text that is not UTF-8. The message names the line to correct. Object names that a
  slicer takes from the model's file name may have them: `M486 AWürfel.stl`, or `NAME='Würfel_stl'` in
  Klipper's `EXCLUDE_OBJECT` commands.
- A file without a nozzle diameter for a printer that takes text G-code. In the slicer's start
  G-code, add the comment line `; nozzle_diameter = 0.4` with the size the file is sliced for,
  then export it again.
- Printer, print, or filament profiles given with the file. Presets do not apply to it.
- A file whose contents do not match its name, or that is over the upload limit or 512 MiB.
- A 3MF with two zip entries of the same name, also when they differ only in upper and lower case
  or in how the path is written.
- A tool command that cannot be read where Print checks tools (a Snapmaker U1 and a Bambu), such
  as `T` with no number. A line number such as `N12` before it is fine.
- A lone carriage return or other unusual line break inside a line. Use normal line endings.

Comments may hold other UTF-8 text, such as `PLA Weiß` or `210 °C` in a preset name. A comment
runs from a `;` to the end of its line. A `;` inside quotes or parentheses, or after a `\`, does
not count, because not every printer reads it as a comment. The same rule applies to files that
Print slices. The printer gets the file's bytes unchanged.

**Binary G-code.** PrusaSlicer exports `.bgcode` by default for many Prusa printers, including the
MINI. For a PrusaLink printer, Print unpacks the file, checks the commands and settings inside as it
checks text G-code, and sends the original file under a name ending in `.bgcode`. It reads the
file again before Start. It refuses a checksum that does not match, a file that ends in the middle
of a block or lacks a block it must have, a block, compression, or packing it does not know, a file
without checksums, printer settings over 64 KiB, and one that unpacks to more than 200 MiB. A file
cut exactly between two G-code blocks looks like a shorter file and is not refused; see below.

**A file without a complete end.** A text or binary file that was cut short can stop before the
commands that turn the heaters off. When a heating command (`M104`, `M109`, `M140`, or `M190`) with a
temperature above 0 is not followed by one that sets it to 0 (or by Klipper's
`TURN_OFF_HEATERS`, or an `END_PRINT` or `PRINT_END` macro),
the estimate and the Start question say that the file does not show a complete end. It is not
refused, because a printer or a macro may turn the heaters off itself, and a file can also be cut
after it turned them off, so no note does not prove that the file is whole. Each nozzle that the
file names with a `T` number is followed on its own. RepRapFirmware's own heating commands (`G10` and
`M568` with temperatures) and chamber heating (`M141`) are not read, so they never cause the note.

A PrusaLink printer that only runs text G-code, such as an MK3 with a Raspberry Pi, cannot print
`.bgcode`, and Print does not know which kind yours is; export text `.gcode` for it. Sending
`.bgcode` has been tested with a mock printer only, not yet with a real one. A slicer may store a
lower-case `e` in `M117` display text as `E`; the printer gets the file as it is.

**Printer model.** A file that names a printer model must be for this printer. Print reads the
name from the slicer's `printer_model` or `TARGET_MACHINE.NAME` comment, and for a sliced 3MF
also from the project's `printer_model` setting; for a `.bgcode` file, from its settings blocks too. Every name it finds must match `model` or a name
in `sliced_for`; case and spaces do not count. Slicers often use a short or a different name, for
example `MINI`, or `MINIIS` with the input shaper profile, in a file for a printer you named
`Original Prusa MINI+`. If they are the same machine, say so:

```toml
model = "Original Prusa MINI+"
sliced_for = ["MINI", "MINIIS"]
```

[`init`](#commands) writes `sliced_for` itself when you name a PrusaSlicer printer preset whose
files say its model. If it could not, and you left the model at its placeholder, it ends by
saying so.

A file for another model is refused, and the message gives both names and the line to set. After
changing `model` or `sliced_for`, restart Print; a sliced job prepared before the change is not
started, so add the file again. A file that names no model is accepted, and the estimate and the
Start question say that it could not be compared. Files that Print slices itself are not compared.
In the [queue](#print-farm-queue), the name also decides which other printers may take the file with
`--target any`.

**Material.** Print does not compare the file with the printer's material, and the estimate and the
Start question say so. For a Bambu printer, the material is compared with the loaded filament, but
only before Start.

**Build volume.** Print compares the file with the printer's build volume only when you set it; see
[Build volume](#build-volume). Without the setting, the estimate and the Start question say that it
was not compared.

**Plates.** For a Bambu printer, `--plate N` on `print`, `check --prepare`, and `queue add`, or the
`plate` field of an upload, chooses the plate of a sliced 3MF:

```sh
dutchman-print print set.gcode.3mf --printer workbench --plate 2
```

Without it, a file with one sliced plate prints that plate, whatever its number. A file with several
sliced plates is refused until you choose one; the refusal lists its plates. The estimate and the
Start question name the plate. The job keeps it for its queue copies and after a restart. A plate
number is refused for every other file and printer.

For other printers, a sliced 3MF is treated as a project and sliced again. In the queue, an already
sliced file stays with [the printer it was added for](#print-farm-queue).

Files that OrcaSlicer 2.3.0 sliced were started on simulated Bambu and Klipper printers: with one
plate, with three, with two of three plates sliced, and with accents in a preset name. Files from
other slicers, and any file on a real printer, are not tested yet.

Text and binary files from PrusaSlicer 2.9.8 were tried with simulated printers: MINI, MK4, and MK4S
presets, preset and model names with accents, arcs, `M117` messages, and a filament change (`M600`).
The commands unpacked from each `.bgcode` file were the same as in the text file. Not tried: files
with thumbnails, because its command line wrote none. Files that OrcaSlicer 2.3.0 sliced were started
on simulated Bambu and Klipper printers: with one plate, with three, with two of three plates sliced,
and with accents in a preset name. No file has been tried on a real printer yet.

### Upload from a slicer

PrusaSlicer and OrcaSlicer can send a sliced file to an OctoPrint host with their own Upload button.
`serve` can take that upload and keep it as a prepared job, ready for you to find, review, and start.

**Not tried with a real slicer yet.** The steps below, and the names in the slicers' windows, may
differ in your version.

1. Make a random key of 16 to 256 letters, digits, or symbols for each printer, for example with
   `openssl rand -hex 16`. Do not reuse a password or a printer's own key.
2. Add this to the [config](#config), with your printer ids, then restart `serve`:

   ```toml
   [slicer_upload]
   enabled = true

   [slicer_upload.keys]
   workbench = "the key you made for workbench"
   ```

   The key decides which printer gets the file, so every printer needs its own.
3. Enter the printer in the slicer:

   | Setting | PrusaSlicer | OrcaSlicer |
   |---|---|---|
   | Where | Printers tab, the gear beside the printer, Add physical printer | The connection button beside the printer |
   | Host Type | OctoPrint | Octo/Klipper |
   | Hostname, IP or URL | `http://127.0.0.1:8730/slicer` | `http://127.0.0.1:8730/slicer` |
   | API Key | The printer's key | The printer's key |

   If Print runs on another computer, use its address instead of `127.0.0.1`, and see `--listen` in
   [Server settings and hardening](#server-settings-and-hardening).
4. Press Test. Then slice, send the file to the printer, and choose **Upload**, not "Upload and Print".
5. Within an hour, find the job and start it. Slicers do not show its id, so list the waiting jobs,
   queue the one you want by its id, and dispatch its entry, which asks you to confirm Start:

   ```sh
   dutchman-print jobs
   dutchman-print queue add --job JOB_ID
   dutchman-print queue proposals
   dutchman-print queue dispatch ENTRY_ID --printer workbench --bed-clear
   ```

   With a service password, set `DUTCHMAN_PRINT_PASSWORD` for these commands too. See
   [Find and start a waiting job](#find-and-start-a-waiting-job).

**An upload never starts a print.** "Upload and Print" is refused with a message and the file is not
kept. Slicers show nothing about an upload that worked, so you would otherwise wait for a print that
does not begin.

- **Files.** The same [already sliced files](#already-sliced-files), checks, and limits as everywhere
  else: text `.gcode`, binary `.bgcode` for a PrusaLink printer, or a sliced `.gcode.3mf` for a
  Bambu printer. A `.gcode.3mf` must hold one sliced plate, because a slicer cannot say which to
  print. In PrusaSlicer, turn off binary G-code first for any printer but a PrusaLink one. Print
  does not slice a project or an STL that arrives this way.
- **With a service password.** A slicer sends only its key. The key replaces
  `DUTCHMAN_PRINT_PASSWORD` for the test and the upload, and opens nothing else: it cannot list
  printers, read jobs, or start or stop anything. Every other route still asks for the password.
- **Wrong keys.** They are refused, but tries are not counted or slowed down; the same is true for the
  password. Use a long random key.
- **On a network.** The key and the file cross plain HTTP unencrypted. Use an HTTPS reverse proxy on a
  network you do not trust.
- **What does not work.** Only the test and the upload are there, so a slicer's printer page or live
  status stays empty. Cura needs an add-on for OctoPrint that asks for more; it is not supported yet.

### Estimates and previews

Estimates come from the slicer's own G-code comments: time, filament length in mm, weight
in g, and layer count when present. Unavailable values remain absent in JSON and display
as `unavailable` on the command line. PrusaSlicer 2.9.8 writes no layer count, so Print counts the
layer changes in the file; for parts printed one after another, the layers of each are added. Run by
Print, it makes no thumbnail, so its jobs have none. A plate PNG or a G-code thumbnail is kept for the
preview route, which always serves PNG. Only the first and last 256 KiB of G-code are inspected for
the other comments and thumbnails. G-code and 3MF files are limited to 512 MiB, previews to 4 MiB, and 3MFs to
5,000 entries. Large thumbnails outside those comment regions are omitted. Missing,
corrupt, oversized, or unreadable previews do not fail preparation. Only the fixed
plate preview path is inspected; malformed G-code thumbnails do not hide later valid
thumbnails. PNG recognition checks the signature without decoding pixels.

Thumbnails in text and binary G-code may be PNG or QOI, the kind that PrusaSlicer profiles for the
MINI and other newer Prusa printers write; Print turns QOI into PNG. The usable thumbnail with the
most pixels is kept, whichever kind it is. A PNG that is cut off or damaged is used only when there
is nothing better. A 3MF's plate PNG comes before the thumbnails in its G-code. QOI pictures are
read up to 4,096 pixels a side and about 4 MiB unpacked: 1,000 by 1,000 pixels with transparency.
JPG thumbnails are not supported yet; in the slicer, choose PNG or QOI for G-code thumbnails. QOI
has been tested with made-up pictures only, not yet with a real slicer's file.

The child runs in the private job folder, with arguments passed directly rather than
through a shell. Both output streams are drained, retaining only their last 8 KiB; failure
messages show at most 20 lines from each, and 400 characters of a line. For PrusaSlicer's messages
about a missing or unsuitable preset, a model that does not fit on the bed, or a model it cannot
read, the error also says what to do. It also says when the slicer crashed: PrusaSlicer 2.9.8 did so
on 3MF parts that touch each other, and the same parts as one STL worked. A slicer that reports success but writes no G-code is an error
too. Timeout and request cancellation kill the child.
Slicer diagnostics may contain local file paths and profile names.

The command lines follow the public [PrusaSlicer profile selection documentation](https://github.com/prusa3d/PrusaSlicer/releases/tag/version_2.8.0-alpha5)
and [OrcaSlicer CLI documentation](https://github.com/OrcaSlicer/OrcaSlicer/wiki/cli_mode).
Use a PrusaSlicer release with those profile-selection flags (2.8 or newer).
Print was tried with PrusaSlicer 2.9.8 (the Linux Flatpak). To repeat that with your own copy, run
`scripts/try-real-prusaslicer.sh <dutchman-print program>` from the source folder. It uses invented
shapes, its own data folder, and simulated printers.

## Filament left

`spool` is an opt-in record you keep yourself. It measures nothing on a printer and sends
no printer command. Use the same `--data-dir` as your service or standalone print commands.
No configuration key is needed. `list`, `add`, `set`, `load`, `unload`, and `remove` all
accept `--json`, including after the subcommand. JSON success is an object with `spools`
and `warnings`; the ordinary command line JSON errors and exit codes apply.

```sh
dutchman-print --data-dir private-jobs spool add --name 'Black PLA' --material PLA --color Black --left 750
dutchman-print --data-dir private-jobs spool list --json
dutchman-print --data-dir private-jobs spool set SPOOL_ID --left 180.5
dutchman-print --data-dir private-jobs spool load SPOOL_ID --printer workbench --slot 0
dutchman-print --data-dir private-jobs spool unload --printer workbench --slot 0
dutchman-print --data-dir private-jobs spool remove SPOOL_ID
```

`--left` is grams, from 0 to 1,000,000 with at most one decimal place. Stored and reported
`left_tenths` is an integer in tenths of a gram. Names may repeat; use the generated ID.
`--name`, `--material`, and optional `--color` are plain text, at most 256 bytes.
`--printer` identifies a local record; loading does not check or contact that printer.
`--slot` defaults to 0 and accepts 0–15. A spool occupies one slot on one printer; loading
another spool in that slot replaces its record. Unloading and removing stop no print.

Preparation compares the estimated weight and material with the recorded loaded spools.
For example, a review says: This print needs 212 g. The spool "Black PLA" has about 180 g
left. Change the spool or be ready to add filament. Different materials also get a note.
These appear in `estimate.note`, in job JSON and the command line review. They never
refuse preparation or change the file, readiness checks, confirmation, or Start.
Just enough filament produces no shortage note. Unknown weight and no spool produce no
shortage note. Estimates still display unavailable weight as before.

Slots match the zero-based order of `filament used [g]` comma-separated values and
`filament_type` semicolon- or comma-separated values in the bounded slicer comments.
There are at most 16 slots. With only a total weight, Print can compare a single loaded
spool in slot 0; distributing a total across several filaments is not supported yet.
The spool IDs are captured when the job is prepared and retained in its review and history.
After changing loaded spools, prepare and review the job again. A spool unloaded afterward
can still receive its already prepared job's deduction; removing it discards that record.

The service accounts for finished jobs during history polling; `spool list` and other spool
commands/routes also replay retained history. A `done` job uses its full estimated weight.
Stopped, cancelled and failed jobs use the last known progress fraction, rounded to a tenth
of a gram, and mark the remaining amount as an estimate. This is not a measurement:
progress may measure time rather than filament. An unknown outcome, missing weight, or
missing progress deducts nothing; `unaccounted_jobs` and text output say to check the spool.
`spool set` records a measured balance and clears those warnings and the partial-print flag.
Weights never go below zero. Check and set the balance if the spool ran out or was changed
mid-print. Jobs never started consume nothing. Jobs prepared before spool tracking have no
spool binding and are not backfilled.

Private `spools.json` holds at most 1,000 spools in 4 MiB. Updates use a separate
operating-system lock (`spools.lock`), private synced replacement, and remembered job IDs
in the same replacement as weight changes. Concurrent services and commands cannot lose
one another's edits or deduct a job twice, including a restart between finish and accounting.
The ID ledger retains at most 20,000 jobs. When it is full, the IDs of jobs that history no
longer holds are dropped; those jobs cannot be counted again. History rotation can remove
old jobs before accounting if spool storage stays unavailable; restore it promptly and
check balances by hand after a long gap. Spool storage never holds a machine-control lock.

A damaged or oversized file is kept as `spools.damaged-ID.json` and tracking continues empty
with a warning. Restore a valid backup or add the spools again. If the file cannot be kept
aside, spool operations report a storage error and preparation goes on without spools.
Printing, Stop, Cancel, and history remain available. Back up this file with your data folder.

### Preset names

`dutchman-print profiles` lists the printer, print and filament preset names of each
configured slicer, marks each as your own or built in, marks the printers whose config uses each name, and shows configured names
it did not find. It runs no slicer, contacts no printer and prints no preset settings.
`--slicer NAME` lists one `[slicers.<name>]` table (`slicer` for the `[slicer]` shorthand),
`--kind printer|print|filament` lists one kind, and `--json` returns the same list.
It reads the data folder preparation uses: `datadir`, or the slicer's normal folder. A missing
folder is reported with the setting to change.

- OrcaSlicer: user and system presets, with the same lookup limits as above. Base presets that
  only other presets inherit from are left out unless your config names one. A name that more
  than one preset has is marked, because preparation cannot choose between them.
- PrusaSlicer: your own presets, named after the `.ini` files in the data folder's `printer`,
  `print` and `filament` subfolders, and the built-in presets of the vendor bundles (`.ini`
  files) in its `vendor` subfolder. From a bundle only the `[printer:NAME]`, `[print:NAME]`
  and `[filament:NAME]` section names and their `renamed_from` lines are read (`init` also reads
  [one printer's model](#commands)); `*name*` templates
  are left out. Old names are not listed. A configured old name is shown as not checked, with
  the new name to set. Built-in
  filaments that `PrusaSlicer.ini` does not list under `[filaments]` are marked not enabled.
  Printer and print presets are all listed, enabled or not, and no compatibility between
  presets is checked. Presets inside PrusaSlicer's program folder but not installed in the
  data folder are not listed. A name that more than one preset has is marked, also when one
  is yours and one is built in: preparation can give PrusaSlicer only the name.
  Symbolic links are skipped; a configured name that may be one of your presets behind a link is
  shown as not checked. A bundle over 32 MiB, bundles over 128 MiB together, or more
  than 20,000 built-in names are skipped with a line saying so, and each folder may hold at
  most 20,000 entries. While a bundle is missing or skipped, a configured name that was not
  found is shown as possibly built in. An empty `vendor` folder means PrusaSlicer's setup was
  not finished; the list says so.
  The bundle section names were checked against the PrusaSlicer 2.9.8 `PrusaResearch.ini`.
  Tried with its command line: an old name is refused, so set the new one; a filament that is not
  enabled is still used if it fits the printer preset; and when one of your filaments has the name of
  a built-in one, the built-in one is used, so give yours another name.
  Not checked: `[filaments]` in a `PrusaSlicer.ini` that PrusaSlicer itself wrote.
- Cura: it uses settings files, not preset names.

The exit status is 1 if a slicer's presets could not be listed; the list says why.

## Find and start a waiting job

A file sent to the running service, over the [API](#plugin-api) or with `queue add`, becomes a job.
`jobs` lists the jobs that are prepared and wait, newest first:

```sh
dutchman-print jobs
dutchman-print jobs --printer workbench
```

```text
NAME           PRINTER    STATE  EST. TIME  EXPIRES IN  JOB ID
bracket.gcode  workbench  ready  0h42m10s   0h57m02s    4f0c2a7e91d35b68a0e4c7f1d2b39658
```

To start a `ready` job, queue it by its id, then dispatch its entry. Dispatch asks you to confirm
Start, as for every queued job:

```sh
dutchman-print queue add --job JOB_ID
dutchman-print queue proposals
dutchman-print queue dispatch ENTRY_ID --printer workbench --bed-clear
```

`queue proposals` prints the dispatch command for you. `--bed-clear` asks you to confirm that you
checked the bed. A `queued` job is in the queue already: start at `queue proposals`. A job that is
not queued is removed after an hour.

`jobs` takes `--server`, `--user`, and `DUTCHMAN_PRINT_PASSWORD` like the `queue` commands, and
`--json` prints the server's reply. It lists at most 100 jobs and says when more wait. It does not
list jobs that the `print` command prepared: those belong to the command line.

## Filament slots

`dutchman-print printers --slots` shows reported slots
in words; `--json` adds a `slots` array to each printer. An empty array means
**not reported**, not that every slot is empty. Tools reported by Moonraker and
Snapmaker U1, OctoPrint temperature entries, and Duet tools show their numbers
and active tool when available. These status answers do not report loaded material
or color. PrusaLink's status shapes in this repository do not report tool-changer
filaments: they remain not reported. Multiple-tool printing retains its existing
backend restrictions; reading tools does not enable it.

Bambu reports up to four AMS units with four trays each and the external spool.
Unit numbers and absolute slot numbers start at zero: unit 2, tray 1 is slot 9.
The external spool is slot 254 and is separate from AMS mapping. Material, hex
color, remaining percent, and active state are shown only when reported. Names
remain unknown where the backend supplies none. An id-only or empty tray object
clears its previous attributes and is shown as empty; an invalid value is unknown.
Partial reports retain unchanged trays, while cleared arrays remove their entries.
Stale or offline Bambu status does not present cached slots as loaded filaments.
None of this has been confirmed on a real Bambu printer yet, so compare the slots with the
printer before you rely on them. The report's `source` field says so too.

Preparing a sliced job adds a filament slots review to `estimate.note` when
requirements, observations, or an explicit mapping are available. It reads
`filament_type` and `filament_colour` (also `filament_color`) from bounded
`Metadata/project_settings.config` in 3MF, or matching G-code comment lists.
Text comments are read from at most the first and last 4 MiB, 100,000 lines per
region, with 4 KiB lines; JSON settings are at most 1 MiB and 64 filaments.
Requirements beyond these bounds are not reported. Binary G-code on a real
PrusaLink printer uses the existing bounded unpacked text.

The review lists each file filament's material and color, empty slots, absent
matches, and equally suitable slots. Matching compares reported material without
case and normalized hex colors when the file names one (RGB and opaque RGBA
are equivalent); an unknown color
does not establish a color match. Missing material or color is not inferred from
a temperature or a preset name. These are notes: existing Bambu material checks
and existing tool restrictions still decide whether a job can be prepared or started.
A damaged optional review value refuses that job's Start; it never prevents
restoration, Stop or Cancel. No extra slot file or background task is created.

For an unambiguous AMS match, the review shows a suggested `--slot-map` option
and the corresponding `ams_mapping` entries. A suggestion is never applied.
If an existing Bambu mapping refusal prevents preparation, its error includes the
same advisory review. Inspect the printer, then prepare again with your choice:

```sh
dutchman-print print part.gcode.3mf --printer bambu --slot-map 1=3,2=0 --json
```

Filament numbers start at 1; AMS slots are 0–15. Use distinct filament numbers
1–64 and a plain string of at most 256 bytes, without spaces or trailing commas.
A map cannot name filaments outside a file's reported list.
Different file filaments may explicitly share a slot. The job option replaces
that job's configured `ams_mapping`; either explicit mapping takes priority over
suggestions. The default with no map remains the external spool for one Bambu
filament. Explicit external-spool mapping and mapping other backends are not
supported yet. The simulator records the option for review without machine I/O.

The API uses the same `slot_map=1=3,2=0` query value or multipart text field.
The chosen job mapping is saved privately with the job, retained by copies, and
shown in its saved estimate and Start question. The confirmation binds the
saved review and file digest. For a job with a chosen mapping, Start rechecks that
mapping and the slots' identities, material, color and occupancy; if they changed since
the job was prepared, prepare and review it again. Without a mapping, a replaced spool
of the right material doesn't block the job. For every job, a slot that changes after
the confirmation invalidates it. Remaining percent
and active-tool changes alone do not mean a spool changed. Stop and Cancel
ignore slot changes and do not decode saved slot fields. Nothing starts as a
result of reporting or suggesting slots.

## Commands

- `care` provides `list`, `add`, `done`, `remove`, `log`, and `suggest` for advisory
  [printer care](#printer-care); every subcommand accepts `--json`.

Use `--help` on the executable or any subcommand to see its commands and options.
The `help` command also shows help, for example `dutchman-print help queue add`.
Use `--version` on the executable to print its version.

Control refusals explain the next step. Unsupported controls direct you to the printer
or vendor software; read fresh status and confirm again when the running job changes.

```sh
dutchman-print find
dutchman-print init
dutchman-print --config config.toml config-check
dutchman-print --config config.toml config-check --slicer
dutchman-print --config config.toml printers
dutchman-print --config config.toml printers --slots
dutchman-print --config config.toml profiles --kind filament
dutchman-print --config config.toml clear workbench --yes
dutchman printers --config config.toml --json
dutchman print bracket.3mf --config config.toml --printer workbench
dutchman-print print bracket.3mf --printer workbench --print-profile Fine --json
dutchman-print print bracket.3mf --printer workbench --bed-clear --yes --json
dutchman-print status JOB_ID
dutchman-print cancel JOB_ID --yes
dutchman-print jobs
dutchman-print pause workbench
dutchman-print resume workbench
```

`dutchman printers …` runs `dutchman-print printers …`; `dutchman print …` runs
`dutchman-print print …`. Other companion commands use `dutchman-print` directly.

`find` lists printers that announce themselves on your network, with the `init` command for
each; see [Find printers on your network](#find-printers-on-your-network).

`init` writes a commented config for one printer; [`init --add`](#add-another-printer) adds
more. On a terminal it asks for the printer
type, its address, the key, password, or access code that kind needs, a name, id, and model,
and, for printers Print slices for, the slicer (PrusaSlicer, OrcaSlicer,
[CuraEngine](#set-up-curaengine-during-init), or
[none](#set-up-a-printer-without-a-slicer)) and its printer, print, and filament preset
names; CuraEngine takes files instead of names. Keys, passwords, and access codes are hidden
as you type. If your terminal cannot hide them, `init` says so before it asks. Every answer also
has a flag, for scripts:

```sh
dutchman-print init --kind prusalink --url http://192.168.1.30 --secret-stdin --name "Workbench MINI" < key.txt
dutchman-print init --kind bambu --host 192.168.1.40 --serial SERIAL --secret-stdin --output bambu.toml < code.txt
```

| Flag | Answer |
|---|---|
| `--kind` | `simulated`, `prusalink`, `octoprint`, `moonraker`, `snapmaker-u1`, `duet`, `duet-sbc`, `repetier`, `bambu`, `elegoo-sdcp`, `snapmaker-2`, or `snapmaker-j1` |
| `--url` | Address for PrusaLink, OctoPrint, Moonraker, Snapmaker U1, Duet (either kind), and Repetier-Server; `http://` is added when left out |
| `--host`, `--port` | Address for Bambu, Elegoo, Snapmaker 2.0, and J1; the port only when it is not the usual one |
| `--api-key` | PrusaLink, OctoPrint, Repetier-Server, and Moonraker or Snapmaker U1 (optional there) |
| `--username`, `--password` | PrusaLink login instead of an API key; `--password` is also the optional Duet machine password, for either Duet kind |
| `--serial`, `--access-code` | Bambu serial number and LAN access code |
| `--secret-stdin` | Read the API key, password, or access code from standard input instead of a flag: one line, at most 4,096 bytes. With `--username` it is the PrusaLink password |
| `--cert-sha256` or `--ca-file` | Bambu trust; leave both out to read the fingerprint later |
| `--read-certificate` | Bambu only: read the certificate from the printer now and ask whether to trust it (see [Read a Bambu certificate](#read-a-bambu-certificate-during-init)) |
| `--accept-certificate SHA256` | With `--read-certificate`: trust the certificate only if it has this fingerprint; required without a terminal |
| `--profile` | Elegoo `centauri` or `resin` |
| `--nozzle-diameter` | PrusaLink fallback, Duet (either kind), or Repetier-Server installed nozzle, in millimetres |
| `--storage` | PrusaLink storage path name, such as `local` or `usb`; omit for automatic selection |
| `--slug` | Repetier-Server printer slug, from the server's printer settings |
| `--slicer` | `prusaslicer` (default), `orcaslicer`, or `cura`; PrusaLink needs PrusaSlicer and Bambu needs OrcaSlicer. Or `none` for a printer that [only gets already sliced files](#set-up-a-printer-without-a-slicer) |
| `--definition FILE` | CuraEngine only: the printer definition JSON file; required without a terminal |
| `--settings FILE` | CuraEngine only: a settings JSON file; repeat it for more, in order |
| `--printer-profile`, `--print-profile`, `--filament-profile` | Preset names; they default to the MINI or A1 examples on this page |
| `--name`, `--id`, `--model` | Defaults come from the kind; the id defaults to the name in lower case with hyphens |
| `--output FILE` | File to write; otherwise `--config`, `DUTCHMAN_PRINT_CONFIG`, or the platform path above |
| `--force` | Replace an existing file |
| `--add` | Add a printer to an existing file; not with `--force` |

Replace the example preset names with names installed in the selected slicer before slicing.

On a terminal, `init` lists the installed PrusaSlicer or OrcaSlicer presets at each preset
question. They are the names [`profiles`](#preset-names) lists, read the same way:

- Answer with a number from the list or with a name. An empty answer takes the name in brackets.
- Your own presets come first, then the filaments enabled in PrusaSlicer. When there are more
  than 20 names, only your own and the enabled ones are listed, if they number 20 or fewer, or
  else only your own. Otherwise none are listed and `init` asks for part of the name.
- Type part of a name to search all of them. With several words, the name must contain each one,
  in any order and in upper or lower case. Each search starts from the whole list, so add words
  to narrow it. To use exactly what you typed instead, type it again.
- `(own)` and `(not enabled)` are shown only where the listed names differ in that.
- For a PrusaSlicer printer preset that you name, at the question or with `--printer-profile`,
  `init` reads its `printer_model` and writes it as
  [`sliced_for`](#already-sliced-files), so sliced files for that model are accepted. It reads
  your own preset's file, or the preset and the templates it inherits from in the vendor
  bundles. Nothing is written when you keep the example name with an empty answer, when the line
  is missing or presets of that name disagree, or when a bundle cannot be read. OrcaSlicer and
  CuraEngine setups get no `sliced_for`.
- `init` does not check which presets go together: a listed print or filament preset may not
  fit the printer preset you chose. Names often say which printer they are for, such as `@MINI`.
- An old PrusaSlicer name (`renamed_from` in a vendor bundle) offers the new name.
- A name that is not in the list can still be used. `init` says either that it is not among the
  installed presets or, when that is not certain (not every preset could be read, or it may be
  behind a link), that it could not be checked.
  With more than 20 names, type it a second time to use it.
- A name that more than one preset has is marked, because preparation cannot choose between
  them.
- A preset whose name has control characters or starts with a hyphen cannot be used. Rename it
  in the slicer first. `init` does not take a typed name that starts with a hyphen, which also
  rules out PrusaSlicer's `- default …` presets.
- Without a data folder, or when it cannot be read or has no presets to list, `init` says why
  and asks you to type the name. With `--add` it reads the `datadir` of the slicer table the
  printer will use.

Without a terminal, `init` never asks: a missing required answer is an error naming its
flag, and answers with defaults use them. A flag the chosen kind does not use is refused.
Everyone on the computer can see a running command's flags, and flags can end up in your shell
history. Give a key, password, or access code with `--secret-stdin`, or answer the questions
instead; the file or program it comes from should be readable by you only.
`--secret-stdin` takes no value, and a mistake next to a secret flag is reported without
repeating your arguments.

Stopping `init` with Ctrl-C (on Linux and macOS also by closing the terminal or with `kill`)
puts typing back to normal, removes a half-written file, and says whether the file was written.
Pausing a hidden question with Ctrl-Z and continuing with `fg` keeps your typing hidden.

`init` creates the file's folder if needed and refuses to replace an existing file unless
given `--force`. On Unix the file is created with mode 0600. Before writing, the text is
checked with the same loader every other command uses; a refused answer shows the loader's
message and writes nothing. Credentials go only into the file, never into the output.
`init` contacts nothing, with two exceptions. On a terminal, it
[looks for printers on your network](#look-for-printers-during-init) when you answer yes to that
question, and it reads a Bambu printer's certificate when you give `--read-certificate` or answer
yes to that question. It never runs the slicer, does not
check that the slicer exists, and never refuses a preset name for not being installed
(`config-check --slicer` checks both); without a terminal it does not look for presets at all. Its last lines name the next commands: `printers` to read
the printer, then `serve`, and `queue add` for a printer without a slicer. Bambu printers are written with `lan_control = false`; without
a trusted certificate, the file loads only for `fingerprint` until you add one, and
the closing message names that command first. Elegoo and Snapmaker 2.0 and J1 printers are
written as monitoring only, without a slicer.

`service-file` prints a file that keeps `serve` running in the background; see
[Background service file](#background-service-file).

`config-check` loads the config as every command does, without contacting a printer or starting
a program. It shows which file was used and why, whether others can access it (Unix), what Print
can do with each printer, with which slicer, and in which build volume, and where each slicer's executable is. It never
shows addresses, serial numbers, keys, or codes. It exits with 0 when everything needed is
there, and 1 with one `Problem:` line per thing to fix: a config the loader refuses (only the
first such error is shown), a missing slicer a printer needs, or an unreadable Cura file, slicer
data folder, or Bambu `ca_file`. Preset names are checked only with `--slicer`. `--json` gives the
same report as `config`, `backend`, `printers`, `slicers`, `problems`, and `ok`.

`config-check --slicer` also looks for everything your slicers need: each slicer's program, even
when no printer uses that slicer; the presets of every printer that slices; and Cura's definition
and settings files, which must be valid JSON and at most 64 MiB together. It looks where preparing
a job looks, and still starts no program, contacts no printer, and writes nothing. PrusaSlicer
preset names are looked up in the same list that `profiles` shows. Each item gets one line:

| Result | Meaning | Exit status |
|---|---|---|
| `Found` | It is there. | |
| `Missing` | It is not there, or a Cura file is not valid JSON or takes the configured files over 64 MiB. A PrusaSlicer name is missing only when every vendor bundle could be read. | 1 |
| `Refused` | It is there, and preparing a job would refuse it: two OrcaSlicer presets with one name, a damaged preset file, or a parent chain that is broken or goes in a circle. Also Cura definitions that inherit from each other in a circle, which no job can use, and Cura files that exceed 256 files or 64 MiB with everything they inherit, which jobs for a real printer refuse. | 1 |
| `Cannot tell` | Print cannot know, and the line says why: an old PrusaSlicer name (with the new one), a name that may be in a vendor bundle or behind a link that was not read, a Cura definition that the program may find in a folder Print does not know, or a file or folder that cannot be read. | unchanged |
| `Note` | Something is missing or refused for a slicer that no printer uses. | unchanged |
| `Nothing to check` | A printer with `slicer = "none"`, which takes only already sliced files. | unchanged |

A parent preset that is not there is shown as `Missing`, with its name.

For Cura, the check follows `inherits` and the extruder definitions in `machine_extruder_trains`
as preparing a job does: next to the file that names them, then in the `CURA_ENGINE_SEARCH_PATH`
folders. Run it with the same `CURA_ENGINE_SEARCH_PATH` as `serve`. Inherited definitions get a
line only when something is wrong. One that is not there is `Missing`, with the folders searched
and the setting to change. It is `Cannot tell` when `path` is a script, which may give the engine
other folders, or when two folders have a file with the same name and only one of them leads to
the problem.

With `--json`, the items are in `slicer_checks`, each with `slicer`, `printer` (null for programs and Cura files), `key`,
`value`, `result` (`found`, `missing`, `refused`, `cannot_tell`, `note`, or `not_needed`), and
`message` (null when found). When the config itself is refused, presets are not checked, but
programs and Cura files are if the file can be read as TOML.

`printers` writes one line per printer, such as `Workbench demo: idle`. `--json` returns
the same array as `GET /api/v1/printers`. The CLI calls the backend directly; no server is needed.

JSON output has exactly one document on stdout, including failures. This applies to
`printers`, `profiles`, `find`, `history` (including `--summary`), `check`, `fingerprint`, and every
`queue` and `spool` subcommand with `--json`, and always to `print`, `status`, `cancel`, `stop`, `pause`, and
`resume`. Successful responses retain their command-specific fields. Failures return
a JSON object with a required `error` string and optional `sent` boolean, whose only
value is `false`; diagnostics, usage, progress, and confirmation hints go to stderr.
Backend `NotSent` failures add `"sent":false`, matching the HTTP API: nothing was sent
to the printer. A Cancel that was [not sent](#words-used-here) leaves no cancellation mark of its own;
later status reads do not send Cancel because of that refusal, and a fresh confirmed
Start or Cancel remains available. Concurrent Cancels retain their own marks.
After a service restart following a not-sent Start, Stop, Cancel, Pause, or Resume,
reviewed jobs require a fresh bed-clear acknowledgement, even if the refusal
preserved it in memory. Restart does not retry the refused control or create a
cancellation mark. History recovery uses the last durable pending snapshot.
For example, an unsupported Stop returns:

```json
{"error":"Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban.","sent":false}
```

Other errors omit `sent`; its absence makes no delivery guarantee. For example, an
[uncertain](#words-used-here) command reply (also forwarded by the queue CLI) returns:

```json
{"error":"Duet returned an unconfirmed command reply. Read fresh status to reconcile the job; the command will not be repeated."}
```

Error documents are capped at 64 KiB (65,536 bytes), including JSON escaping.
Oversized messages keep a UTF-8 prefix, with 64 bytes reserved for object formatting
and the delivery marker; truncation preserves `sent: false`. There is no truncation
field. Invalid arguments return `{"error":"Invalid command arguments. Read stderr for usage."}`
without `sent`.
Exit status is 0 on success, 1 on a runtime error or refusal, and 2 on invalid arguments.
For `stop`, `cancel`, `pause`, `resume`, and Start (`print --bed-clear --yes`):

| Result | Exit status |
|---|---|
| Success | 0 |
| Nothing sent (`"sent": false`) | 1 |
| Uncertain outcome | 1 |

Scripts distinguish the two failures by the JSON `sent` field: only `"sent": false`
establishes that nothing was sent. An omitted field does not establish delivery;
read fresh status to reconcile an uncertain outcome, and never automatically repeat Start.

Declining an interactive confirmation returns JSON `null` and status 0 without acting;
`print` returns the prepared job instead, and `queue dispatch` without `--json` says that nothing
was started. If saving fails after the command acted, stdout
has the command's result, stderr has the error, and the exit status is 1.
Help and version requests print plain text and exit 0, even alongside `--json`.

`print` accepts a single `.3mf`, [`.stl`](#stl-files), or
[already sliced file](#already-sliced-files), `--printer ID`, and optional `--printer-profile`,
`--print-profile`, and `--filament-profile` names. It checks the file and prepares a job,
shows the estimate, then asks two separate questions on a terminal: acknowledge the checked,
clear bed, then start the named job. Each challenge summary shows the current printer state;
the bed question reads like `Have you checked that the bed on Workbench is clear? (idle)`.
Without a terminal it refuses to start unless `--yes` is present. `--json` never prompts:
without `--yes` it prepares only and returns the ready job and estimate; with `--yes` it
starts and returns the printing job. Estimates go to stderr in plain mode; job JSON goes
to stdout. `status`, `pause`, `resume`, and confirmed `cancel` return job JSON.
`status JOB_ID` and `cancel JOB_ID` take tracked CLI job ids.
`pause PRINTER_ID` and `resume PRINTER_ID` take configured printer ids.
`cancel`, `pause`, and `resume` ask for confirmation on a terminal unless given `--yes`.
Scripts must pass `print ... --bed-clear --yes` after checking the bed.
`clear <printer> [--yes]` only prints what would be acknowledged and explains that clearance
is kept only by a running server; it cannot authorize a later CLI run.

Without `backend.slice = true`, the simulator refuses STL files, reads time and
filament from already sliced files without checking their nozzle, and otherwise estimates from the compressed 3MF size in bytes: seconds = 60 + size / 1024,
filament mm = size / 10, filament g = size / 1000, and layers = 1 + size / 4096.
Integer divisions round down. These are demonstration values, not slicing results.
Profile names affect slicing only when it is enabled. Started jobs progress with elapsed
time, pause freezes progress, resume continues, and cancel ends the job.
Simulated controls are `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.

### Set up CuraEngine during init

`init` offers CuraEngine for OctoPrint, Moonraker, Snapmaker U1, Duet (either kind), and
Repetier-Server printers. It asks for one definition file, then for settings files one at a
time until you leave the answer empty. Later settings files override earlier ones.

```sh
dutchman-print init --kind moonraker --url http://klipper.local:7125 --slicer cura --definition printer.def.json --settings material.json --settings quality.json
```

- Each file must exist. The config gets absolute paths, because `serve` may start in another
  folder. The files themselves are not read, so their contents are not checked.
- There are no preset names; `--printer-profile`, `--print-profile`, and `--filament-profile`
  are refused with CuraEngine.
- One step is left to you, because CuraEngine does not write its nozzle size: Add the comment
  line `; nozzle_diameter = 0.4`, with the size in `machine_nozzle_size`, to
  `machine_start_gcode` in the Cura files. Without it, every job for a real printer is refused.
- Set `path` in the written file when `CuraEngine` is not on PATH.

### Set up a printer without a slicer

If you slice in the slicer's own window and only want Print to queue, send, and watch the file,
answer `none` to the slicer question, or give `--slicer none`:

```sh
dutchman-print init --kind moonraker --url http://klipper.local:7125 --slicer none
```

- `init` writes `slicer = "none"` for the printer and no slicer table, and asks for no preset
  names or Cura files. `config-check` then looks for no slicer for it.
- It works for every kind that takes [already sliced files](#already-sliced-files). Kinds that
  Print only monitors have no slicer anyway, and `--slicer` is refused for them.
- Preset names and Cura files given with `--slicer none` are refused. On a terminal, `none` is
  not offered when you give any of them as a flag.
- Give the printer's real model: a sliced file that names another one is refused. If you keep the
  placeholder, `init` ends by saying how to set `model` or `sliced_for`.
- The last lines show how to add a file: `queue add part.gcode`, or `part.gcode.3mf` for Bambu.
  PrusaLink also takes `.bgcode`.
- To let Print slice for this printer later, remove its `slicer = "none"` line, set its
  `printer_profile`, `print_profile`, and `filament_profile` to your preset names, and add a
  `[slicer]` table with `kind = "prusaslicer"` or `kind = "orcaslicer"` if the file has none. Then
  restart `serve`.
- With `--add`, the other printers keep their slicers. A file with a table named `[slicers.none]`
  is refused, because `slicer = "none"` would select that table.

### Read a Bambu certificate during init

Print talks to a Bambu printer only after you trust its certificate. On a terminal, `init` asks
for a fingerprint you already checked, then whether to read the certificate from the printer
now or later. `--read-certificate` skips both questions and reads it.

1. `init` opens a TLS connection to the printer and reads the certificate, with the same time
   limit as the `fingerprint` command. It sends no access code, login, or command.
2. It shows the SHA-256 fingerprint, subject, issuer, and validity dates. Accepting them trusts
   whatever answered at that address, so compare the fingerprint independently first (see
   [Bambu Lab LAN control](#bambu-lab-lan-control-experimental)).
3. Only a yes writes `cert_sha256`. After a no, `init` writes the file without it and names the
   `fingerprint` command; `init --add` writes nothing.
4. Just before writing, `init` reads the certificate once more. If it changed, nothing is written.

If the printer cannot be reached, nothing is written and the message says what to check. Ctrl-C
also writes nothing.

A script gives the fingerprint it expects. Without `--accept-certificate`, or when it does not
match, nothing is written and the message shows the printer's fingerprint:

```sh
dutchman-print init --kind bambu --host 192.168.1.40 --serial SERIAL --secret-stdin --read-certificate --accept-certificate SHA256 < code.txt
```

### Find printers on your network

`find` listens for four seconds and lists the printers that announce themselves:

```sh
dutchman-print find
dutchman-print find --seconds 10 --json
dutchman-print find --identify
```

```text
Workbench: octoprint at 192.168.1.30
  dutchman-print init --kind octoprint --url http://192.168.1.30:5000
```

Run the line under a printer to write its config; `init` then asks for the key. The line has
`init --add` when the config file already exists. A printer whose address and port are already in
the config is marked with its id and gets no line. A printer that is configured through another
port, such as a web server in front of it, is not recognized.

**What it sends.** Only the standard multicast DNS question (RFC 6762 and RFC 6763), to
224.0.0.251 port 5353 on the local network. It repeats the question while it listens and asks for
an address or port that an answer left out. Without `--identify` it never connects to a device.
With or without it, `find` never signs in to or commands one. `init` searches only when you answer
yes to its question; `serve` never searches.

| Printer | Announced as | Found when |
|---|---|---|
| OctoPrint | `_octoprint._tcp` | its bundled Discovery plugin is on |
| Klipper with Moonraker | `_moonraker._tcp` | `moonraker.conf` has a `[zeroconf]` section |
| PrusaLink | `_http._tcp` | you add `--identify` |
| Duet without a single-board computer | `_http._tcp` | you add `--identify`, and it answers without a login |

**PrusaLink and Duet.** Routers, TVs, and office printers also announce a web page as `_http._tcp`,
so that announcement alone is not enough. `find` only says how many such devices answered.
`find --identify` then sends each of them at most two plain `GET` requests, without a key:

| Request | Recognized by |
|---|---|
| `/api/version` | PrusaLink: status 401 with a Digest sign-in challenge whose realm is `Printer API` or names Prusa |
| `/rr_model?key=state&flags=d99v` | Duet: status 200 with a `state` object that holds a known [status](#duet-reprapfirmware-standalone) |

The second request is sent only when the first got a different answer. Requests go only to private or
link-local IPv4 addresses, or unique local IPv6 addresses, that the device itself answered from.
HTTPS pages and printers already in the config are not asked. Redirects are not followed. Each
request has two seconds, at most 16 KiB of headers and 16 KiB of body are read, at most 8 requests
run at once, and at most 32 are sent in total. This adds up to about ten seconds to the search. A
device with an unclear answer is counted but not listed.

`--identify` has been tested with simulated devices only, not yet with a real PrusaLink or Duet
printer; the [hardware checklist](hardware-checklist.md#find-printers-with---identify) says what to
check. Your printer's address on its screen always works.

Finding other kinds is not supported yet: Duet with a single-board computer, Repetier-Server,
Snapmaker, Bambu, and Elegoo. Read the address on the printer's screen and give it to `init`. If a
printer listed as `moonraker` is a Snapmaker U1, use `--kind snapmaker-u1`. If one listed as `duet`
has a single-board computer, use `--kind duet-sbc`.

- **Nothing found.** Guest networks and other subnets hide printers, and so can a firewall on this
  computer. The address on the printer's screen works without `find`.
- **Several networks.** `find` asks over IPv4 on the network your computer uses by default. Asking
  on every network interface is not supported yet; a VPN can also take the question elsewhere.
- **IPv6.** An IPv6 address in an answer is used when there is no IPv4 address. Link-local
  addresses (`fe80::`) are listed without an `init` line, because a config cannot hold them yet.
- **Trust.** Any device on the network can announce any name and address. Compare the address with
  the printer's screen before you give Print its key.

| Option | Meaning |
|---|---|
| `--seconds` | How long to listen, from 1 to 30; 4 by default |
| `--identify` | Also check devices with a web page for PrusaLink and Duet, as described above |
| `--json` | Write one JSON document instead of text |

The JSON has `printers`, `more` (whether more than the 64 listed printers answered), and `notes`
(the advice shown under the list). Each printer has `name`, `kind`, `address`, `url`, `configured`
(its id in the config), and `init` (the command); the last four can be `null`. Finding nothing
is not an error: the exit code is 0.

### Look for printers during init

On a terminal, when the kind is `octoprint`, `moonraker`, `prusalink`, or `duet` and you gave no
`--url`, `init` asks "Look for printers on this network?". The default is no. After a yes it runs
the same four-second search as [`find`](#find-printers-on-your-network) and lists the printers of that kind:

```text
OctoPrint printers that answered:
  1. http://192.168.1.30:5000  Workbench
  2. Type the address myself
Any device can announce any name. Check the address on the printer's screen before you give Print its key.
Printer (number) [2]:
```

For `prusalink` and `duet`, a yes also sends each device with a web page the one `GET` request for
that kind, without a key, as `find --identify` does. `init` says so before it asks. For `octoprint`
and `moonraker` it connects to nothing.

Choosing a printer fills in its address only. `init` shows that address, does not sign in to it,
and asks every other question as usual. With `--add`, a printer already in the file is marked with
its id. When no printer of that kind answers, or the search fails, `init` says so and asks you to
type the address. Without a terminal, `init` never searches.

### Add another printer

`init --add` asks the same questions, or takes the same flags, and appends one `[[printers]]`
table to an existing config:

```sh
dutchman-print init --add
dutchman-print --config farm.toml init --add --kind moonraker --url http://klipper.local:7125
```

Everything already in the file stays as it was, including comments, order, and line endings,
and the file keeps its mode. A default name or id that is taken gets a number. When the file
has `[slicers.<name>]` tables, the new printer names the one it uses. The whole result is
checked with the loader before it replaces the file. Restart `serve` afterwards.

When the printer needs a slicer that none of those tables has, or Cura files other than theirs,
`--add` also writes a new `[slicers.<name>]` table and sets `slicer = "<name>"` on that printer
only. A second Cura table takes over `path` when the file's Cura tables all
set the same one. If the file already has a table with the same Cura files, the printer uses it;
without a terminal and without `--definition`, it uses the file's one Cura table.

A file without any slicer, such as one with only monitoring-only printers, gets the `[slicer]`
table that plain `init` writes when the new printer uses PrusaSlicer or OrcaSlicer, and
`[slicers.cura]` when it uses CuraEngine. Without a terminal and without `--slicer`, printers that
accept any slicer get PrusaSlicer, as with plain `init`. The closing text names the added table.

`--add` writes nothing and says what to do next when:

- the file does not exist or does not load, or it changed while `init` was running;
- the name or id is already used, or the file already has 64 printers;
- the printer is simulated and the file holds real printers, or the reverse;
- the file has no slicer at all and another printer in it would start using the new `[slicer]`
  table. The message lists those printers;
- the printer needs a second slicer and the file has one `[slicer]` table. Use
  `[slicers.<name>]` tables instead (see [Slicer](#slicer)); `--add` does not rewrite your file;
- a new slicer table would leave another printer without a clear choice, because it uses the
  file's one slicer without naming it. The message lists those printers and the line to add;
- a Bambu printer has no trusted certificate (not supported yet). Use `--read-certificate`,
  `--cert-sha256`, or `--ca-file`;
- a certificate read with `--read-certificate` is not accepted, or the printer cannot be reached;
- the file lists printers as `printers = [...]`, or it has two tables for the same slicer and
  there is no terminal to ask which one to use.

### Simulated scenarios

A simulated printer can show things going wrong, so you can see how Print, a farm queue, and
the SolidCraft plugin respond without hardware. Add any of these keys to a `[[printers]]`
entry of a `simulated` backend. Without them the printer is healthy, as described above.

```toml
[[printers]]
id = "sim-error"
name = "Printer with an error"
model = "Example model"
fault = "error"

[[printers]]
id = "sim-flaky"
name = "Printer whose jobs fail"
model = "Example model"
fail_after_seconds = 30
```

| Key | Effect |
|---|---|
| `offline = true` | Status reports `offline` with a detail. Preparing and every action are refused as unavailable before anything happens. |
| `fault = "error"` or `"attention"` | Status reports that state with a detail. Start is refused, as real printers in those states refuse it. |
| `external_job = "name"` | Status reports `printing` a job Print did not start, under that name. Start is refused as busy and a queue skips the printer. Stop works after its normal confirmation and leaves the printer idle; pause and resume are refused. |
| `fail_after_seconds = N` | A job Print started ends as `failed` after N seconds of simulated printing (1 to 31536000) instead of `done`, and history records the outcome `failed`. A value at or above the job's estimate has no effect. |
| `pause_uncertain = true` | Pause of a job Print started fails with an [uncertain](#words-used-here) outcome (no `sent: false`). Fresh status still reports printing. Stop and Cancel remain available with their normal confirmation. |
| `unsent_controls = ["stop"]` | Each listed control (`start`, `pause`, `resume`, `cancel`, `stop`) is refused before anything is sent, with `sent: false`, after its normal confirmation. |
| `uncertain_controls = ["stop"]` | Each listed control fails with an [uncertain](#words-used-here) outcome (no `sent: false`). Use `pause_uncertain` for Pause; a control cannot be in both lists. |
| `bed_sensor = true` | The printer reports a clear bed whenever it is idle and healthy, so `needs_clearing` is false and no bed acknowledgement is needed, like a printer with a bed sensor. |

Use at most one of `offline`, `fault`, and `external_job` per printer. Unknown values are
refused when the config loads, and these keys are refused with any other backend. Scenarios
change only what the printer reports: confirmations, controls, the bed check, and the rule
that an uncertain start is never retried apply as usual.

To try the three control outcomes, use `external_job = "Part"` and request pause:
Print refuses it with “Nothing was sent to the printer.” On that same printer, confirm
Stop to see a successful stop and idle status. For uncertainty, set
`pause_uncertain = true` on a healthy simulated printer, start a job normally, then
request pause. Read fresh status after the error; do not infer that nothing was sent.
You can still confirm Stop. These scenarios never contact hardware.

CLI simulation state is saved in the private data folder, separately for each config path,
so later commands can read and control it. Jobs older than one hour are removed on the
next command. One CLI command at a time may change that state.
With real printers, `stop` goes out even while another command is running or when the data
folder cannot be used; it then adds no history record of its own.

### Saved service state

The service persists its separate job state in its private data folder. Only one server may
use a data folder at once. Operating-system locks release when the holding process exits, including after a crash.
Leave `serve.lock` and CLI `.lock` files in place; removing a live lock file can allow
two processes to use the same state. Tracked jobs are
reloaded and reconciled from live status before control after a restart.
For unreadable or damaged saved files, see [Damaged private state](#damaged-private-state).
History failures are handled separately as described in [Print history](#print-history).

Every five minutes, the service checks for expired jobs. It saves state only when
expiry changes it or an earlier save failed or ran out of time. Printer polling alone does not save
`jobs.json`, `saved.json` or `safety.json`. Machine actions retain their immediate
saves; Stop and Cancel still reach the printer before saving their result,
even while Start is waiting for its safety state to be saved. Pending history writes do not
delay sending Stop or Cancel. A Stop or Cancel during that save prevents
the pending Start from being sent.

| Data-folder file (patterns relative to the data folder) | Write trigger | Steady idle / printing / offline writes |
| --- | --- | --- |
| `jobs.json` | Preparation, job actions, forgetting expired jobs; see [Save limits](#save-limits) | None from the timer without expiry; actions save immediately |
| `saved.json` | Saved job metadata and action checkpoints, expiry | None without a checkpoint requiring changes or a failed-save retry |
| `queue.json` | Queue add, edit, removal, preparation and dispatch results | None without queue operations |
| `safety.json` | Review, clearance and machine-action checkpoints; expiry | None from status polling alone |
| `confirmations.json` | Consuming or invalidating confirmations | None without confirmation use |
| `history-pending.json` | Pending audit metadata changes and migration | None without audit changes |
| `notify.json` | With [notifications](#notifications): an ended print, bed-clear record, attention change, or program about to start | None without one of those; never written without `[notify]` |
| `history.jsonl` | Finished-job or bed-clear record; bounded journal compaction | None until a record is available; failed history storage can be retried by polling |
| `care.json`, `care.new` | Care tasks, running totals and completion log; atomic private replacement | On care mutations or newly observed print history |
| `care.lock` | Exclusive care access shared by service and CLI | No periodic content writes |
| `care.damaged-*.json` | Unique recovery copy of damaged or oversized care data | On detecting damage; no machine action |
| `results.jsonl` | Saved answers about finished prints, compacted when needed | None without an answer |
| `results.jsonl.damaged`, `result-context.jsonl.damaged` | Incomplete last lines preserved before the next write | Only when recovering an incomplete line |
| `result-context.jsonl` | Preparation time, known piece count and filament preset, compacted when needed | None without a new preparation |
| `results.lock`, `result-context.lock` | Open/create for exclusive access | No periodic content writes |
| `history.lock`, `serve.lock` | Open/create for exclusive access | No periodic content writes |
| `stop-*.json` | Best-effort receipt after successful Stop, shared by CLI and service | None without Stop |
| `history-pending.damaged.json`, `simulation-*.history-pending.damaged.json` | Recovery copies an unreadable pending-history payload when possible | On loading damaged pending state, not a timer |
| `simulation-*.json`, `simulation-*.printers.json` | CLI simulated or real-printer job snapshot, keyed by config path; commands save results and expiry | No background CLI timer; even a read command can reconcile history and save state |
| `simulation-*.safety.json`, `simulation-*.printers.safety.json` | CLI safety checkpoints | During CLI commands, no background timer |
| `simulation-*.history-pending.json`, `simulation-*.printers.history-pending.json` | CLI pending audit changes and migration | During CLI history reconciliation and actions |
| `simulation-*.lock`, `simulation-*.printers.lock` | CLI opens/creates the matching exclusive state lock | No periodic content writes |
| `jobs.new`, `saved.new`, `queue.new`, `safety.new`, `confirmations.new`, `history.new`, `history-pending.new`, `history-pending.damaged.new`, `notify.new`, `stop-*.new`, `simulation-*.new` | Atomic replacement scratch files; replace the final extension with `.new`, then rename over the destination | Same trigger as that state save; no independent timer |
| `*/input.3mf`, `*/input.stl`, `*/input.gcode`, or `*/input.bgcode`, `*/sliced.gcode`, `*/sliced.3mf`, `*/preview.png` | Upload, queue preparation copies, slicing and preview extraction in generated job folders | None without preparation; expiry removes old job folders |
| `*/service-job` | An empty marker in each job folder that `serve` makes, so that a new start removes only its own unfinished folders, never the command line's | Once when the folder is made; removed with the folder |
| `*/check/check.zip`, `*/check/*` | Temporary upload validation archive and bounded extracted archive entries; removed after validation | None without preparation |
| `doctor-*/*` | Temporary local cube and slicing output from `doctor --slice`; removed after checks | Only during an explicitly requested slice check |
| `*/dutchman-*.json` | Resolved Orca machine, process and filament presets for external slicing | None without preparation |
| Logs (standard error, and `serve --log-file`) | Actions, diagnostics and failures | No log file unless you ask for [one](#log-file); an external log collector may store them. A printer that is off writes nothing while nothing changes. A print history read or write that fails on every poll is logged when it starts or changes reason, at most once an hour after that with how long it has lasted, and once when it works again |

The table includes CLI files and temporary files that may disappear before a directory listing.
`*` denotes a generated name or archive entry; external slicers may also create their own
scratch files inside the job folder. Explicit CLI output destinations (such as `init`
configuration and `check --out` reports) are user-selected paths, not automatic
data-folder state. Logs go to standard error, and to a file only with `serve --log-file`.

Printing progress and an offline printer do not by themselves cause periodic state
saves. Finished jobs can add history records. Expiry skips printing, paused and
queued jobs. Preparing a job or acting on one can also save related state even
when that state has not changed.

### Unfinished uploads

An upload that is refused or whose connection is lost leaves nothing in the data folder. If the
service itself is ended in the middle of one, the job's folder stays until the next start. Then
`serve` removes a folder only when it made it for a job, no saved job, queue entry or other state
file mentions it, and every state file can be read. Folders made by the command line, or by an
earlier version, are never removed this way.

### Private job paths

Service job and queue entry ids are generated as 32 lowercase hexadecimal characters.
A queue addition with a malformed job id is refused. Restored queue ids, source job ids, prepared
job ids, and saved-job keys are checked before use; malformed state must be repaired or
removed before the service can load it. Job folders stay below the configured data folder.
Preview reads use the job folder's `preview.png`, never a path supplied in stored metadata.

### Damaged private state

A truncated, empty or wrongly typed `jobs.json`, `saved.json`, `queue.json`, `safety.json`
or `confirmations.json` is refused with the file's name and left unchanged. Stop Print, check
the folder's permissions and free space, then restore a valid backup of that file instead of
deleting it, so used confirmations stay used. Fields written by a newer version are ignored. Bed clearance must be acknowledged again after every restart.

Stop keeps working while one of these files cannot be read, because it identifies the print
from the printer itself. The printer list then names the file to repair and offers only
Stop. Stopping this way changes none of the saved files and adds no history record.
A file that is only slow to read is not damaged: after about three seconds the error names the disk
instead, and no backup is needed.
If the disk does not answer at all, Stop waits about a second for each of its requests and
then goes ahead. Cancel uses the same bounded startup wait and can cancel a tracked job
whose record has already loaded, with fresh confirmation and matching live identity.
If its record is unavailable, Cancel refuses; use a freshly confirmed Stop for the live
print instead. Cancel through this fallback also leaves saved files unchanged.
Once the files can be read again, the service loads them by itself.
Where Print can stop only jobs it started itself, as with Repetier-Server, it offers no
Stop until the file is repaired: stop the print in Repetier-Server or at the printer.

#### Save limits

If a state save fails or times out, `GET /healthz` and each printer's API status show
`last_save_failed_at`, a nonnegative 64-bit integer giving the most recent failure time
in Unix seconds. The field is omitted before any save failure. Check the private data folder's
free space and write access. The field goes away after the next save succeeds or the service
restarts. It does not change what the printers can do. Run
`dutchman-print status --server http://127.0.0.1:8730` to read this diagnostic without
opening printer connections. Text output says "The service could not save its state at
<local time>. Check the private data folder's free space and write access." Use `--json`
to retain `last_save_failed_at` in Unix seconds. If the local time zone cannot be determined,
the displayed time uses UTC. `status JOB_ID` keeps its JSON job report and adds the same
field when a save failed during that command. Without `--json`, its state label uses
“[unresolved](#words-used-here)” for `ended`, matching text history; `--json` retains the `ended` code.

For a failure at Unix second 1700000000, text output includes this line when the local
time zone is UTC (the timestamp uses your local offset otherwise):

```console
$ dutchman-print status --server http://127.0.0.1:8730
The service could not save its state at 2023-11-14T22:13:20Z. Check the private data folder's free space and write access.
```

Each private state read or save has a three-second limit; a request that saves several
files can take longer. Stop and Cancel still go out when the disk is full, read-only
or stops answering, subject to their usual confirmation and live-identity checks. Cancel
also goes out when the prepared file was changed or deleted; only Start checks that file.
Their confirmation saves wait at most a quarter of a second each; saving the result
after the printer answers waits at most three seconds in total. If that result cannot
be saved, the service replies "Stop was sent. Cannot keep the job files. Check the
private data folder and the printer's status." (or "Cancel was sent." for Cancel).
If the printer action itself fails, that error takes precedence. A confirmation still
works only once.

Start, including queue dispatch, needs a successful checkpoint before sending.
A failed safety or confirmation save refuses it with "Print could not save its state,
so nothing was sent to the printer. Check the private data folder and its free space."
Bed-clear acknowledgement also requires these saves; a timeout returns an error,
not a successful acknowledgement. Read fresh status and acknowledge the bed again
after repairing storage.

Service queue additions, removals and reordering are rolled back if their save fails.
These failures, queue dispatch checkpoints and the service's job-file checkpoints
report "Cannot keep the job files. Check the private data folder." If Start already
went out before a later save failed, the reply instead begins "Start was sent."
and asks you to check the printer's status as well. Read the tracked job and queue
to reconcile the outcome; never retry Start automatically.

Check the private data folder's free space, write permissions and disk health or
mount availability. A stalled write may leave a `.new` scratch file listed in the
table above; it is not proof that the corresponding state was saved. Preserve the
state files and restore valid backups if damaged, as described above. Check the
printer's live status before deciding what to do next.

| Message | What to do |
|---|---|
| `Cannot keep the job files. Check the private data folder.` | Check free space, permissions, and disk health. Read the job and queue before another action. |
| `<action> was sent. Cannot keep the job files. Check the private data folder and the printer's status.` | Check the printer and tracked job before another action, then repair storage. Never repeat Start automatically. |
| `Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space.` | Repair storage, then read fresh status and review a new confirmation. |
| `Too many saved jobs. Wait for jobs to expire.` | Wait for inactive jobs to expire before preparing another job. |
| `Too many saved jobs. Remove entries and wait for jobs to expire.` | Remove unneeded queue entries and wait for inactive jobs to expire. |
| `Safety state in safety.json exceeds its limits. Check the private data folder.` | Preserve the file and restore a valid backup as described under damaged private state; use Stop if needed. |

### Why a printer is offline

Offline HTTP printer status includes a redacted cause when available: connection refused,
hostname lookup failed, reply timed out, invalid JSON, missing required telemetry, or an HTTPS
certificate verification failure. An untrusted, expired, or wrong-host certificate reports:
"Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname."
Install a certificate trusted by the system, renew an expired certificate, or correct the
configured hostname to match the certificate. Certificate checking stays enabled.
Check the configured API URL, printer kind and connectivity as directed by the detail.
These diagnostics apply to OctoPrint, Moonraker, PrusaLink, Repetier-Server and Duet;
machine command errors and [uncertain](#words-used-here) Start handling remain unchanged.

Offline HTTP printer `detail` also identifies proxy connection failure, timeout,
authentication, tunnel refusal and inability to reach the printer using the fixed
proxy diagnostic sentences. This applies to PrusaLink, OctoPrint, Moonraker, Duet
and Repetier-Server. These messages contain no proxy address or login; command
errors are unchanged.

## Print history

Finished tracked jobs and bed-clear acknowledgements are saved in `history.jsonl` in
`--data-dir` (or `DUTCHMAN_PRINT_DATA`). Use the same private data folder for history and
`serve`. Choose a persistent folder: the default is in the operating system's temporary
folder and can be removed by system cleanup.

```sh
dutchman-print --data-dir private-jobs history --printer workbench --outcome done --since 2026-10-01T00:00:00Z --limit 20 --json
```

`history` lists newest records first, with a default limit of 100 (1–10,000 allowed).
Omit `--json` for one readable line per record. Text labels `ended` as “[unresolved](#words-used-here)”
and `unresolved_after_restart` as “unresolved after restart”. `--printer`, `--outcome`, and `--since`
combine; since is an inclusive RFC 3339 timestamp, including an explicit UTC offset.
`--outcome unresolved` matches `ended`; `--outcome "unresolved after restart"`
matches `unresolved_after_restart`. The existing outcome codes remain accepted.
Outcomes are `done`, `cancelled`, `failed`, `stopped` (a tracked job ended by printer Stop),
`ended` (the execution ended with an unresolved outcome), `unresolved_after_restart`, and
`bed_clear`. External printer jobs are not tracked and do not get job-history records. A job is recorded as `stopped` only when the printer took the Stop, and keeps that outcome even if the job expires first. A concurrent CLI Stop saves a separate best-effort receipt so the service can retain `stopped` when it observes cancellation of that file execution. History reads also apply the receipt if the service archived cancellation while the CLI Stop was still returning; JSON, CSV, filters and summaries agree without adding a second entry. Only cancellations observed between that Stop request and its successful receipt qualify. Damaged or missing receipts never block printer actions.
A ready job cancelled before Start has no start time or duration.
If a job ends while its Stop is still being answered, Print waits for that answer before it
records the outcome.

JSON and CSV keep the codes `ended` and `unresolved_after_restart`; the
`--outcome` filter accepts either the code or the word.

For example, plain-text `history` output for two unresolved records is:

```text
2026-10-03T01:00:00Z bench unresolved after restart Bracket
2026-10-02T01:00:00Z bench unresolved Gear
```

### Summary and CSV

```sh
dutchman-print --data-dir private-jobs history --summary --since 2026-10-01T00:00:00Z
dutchman-print --data-dir private-jobs history --summary --printer workbench --json
dutchman-print --data-dir private-jobs history --csv --since 2026-10-01T00:00:00Z > october.csv
```

`history --summary` reports, per printer and in total, the number of finished jobs by
outcome (`done`, `failed`, `cancelled`, `stopped`, `unresolved`, `unresolved after restart`),
the success rate, total and average print time, and the time of the last finished job.
It covers every retained record that matches `--printer` and `--since`; `--outcome` and
`--limit` are refused. Success rate is `done` divided by jobs that ran (jobs with a
Start-attempt time; an attempt does not prove delivery or success), and is `-` when nothing ran.
Print time sums `duration_seconds` over the jobs that have one; the average divides by
that same count. Bed-clear acknowledgements are counted in their own `bed_clears` column
and are not jobs. The default output is a table; `--json` prints the same figures with
the unchanged keys `ended` and `unresolved_after_restart`:

```text
PRINTER  JOBS  DONE  FAILED  CANCELLED  STOPPED  UNRESOLVED  UNRESOLVED AFTER RESTART  SUCCESS  TOTAL TIME  AVG TIME  LAST FINISHED         BED CLEARS  ESTIMATED FILAMENT (DONE JOBS)
bench    3     2     1       0          0        0           0                         66.7%    0h06m40s    0h03m20s  2026-10-03T01:00:00Z  1           41.5 g from 2 of 2 jobs
TOTAL    3     2     1       0          0        0           0                         66.7%    0h06m40s    0h03m20s  2026-10-03T01:00:00Z  1           41.5 g from 2 of 2 jobs
```

The last column adds the filament that the slicer estimated for jobs that finished as `done`,
and says how many of those jobs had a value: `41.5 g from 12 of 15 jobs`. It is an estimate,
not a measurement. Failed, stopped, cancelled and unresolved jobs used an unknown amount and are left out,
so real use can be higher. A missing, zero or implausible value (over 1,000,000 g) is not counted. The column is `-`
when no job finished as `done`. In `--json` the fields are `estimated_filament_g` and
`filament_jobs`.

`history --csv` writes the records matching the usual filters (`--limit` still defaults to
100) as CSV with a header row and one column per record field: `printer`, `printer_kind`,
`job_id`, `job_name`, `file_name`, `file_size`, `source`, `outcome`, `started_at`,
`ended_at`, `duration_seconds`, `estimate`. Fields containing commas, quotes or line breaks
are quoted as in RFC 4180, rows end in CRLF, absent values are empty, timestamps are as
stored, and `estimate` holds its JSON text. CSV and JSON retain the outcome codes:
`ended` means [unresolved](#words-used-here) and `unresolved_after_restart` means unresolved after restart. `--csv` cannot be combined with `--json` or
`--summary`. Without an output flag, history uses readable text.

Names come from uploaded files, and a spreadsheet can run a cell that starts with `=`, `+`,
`-`, `@`, a tab or a carriage return as a formula. Text cells that start that way, also after
leading spaces, get a single quote (`'`) in front: `=part` is written as `'=part`. Numbers
and timestamps never change. A script that needs the exact names should read
`history --json`, which adds no quote. `GET /api/v1/history?format=csv` writes the same cells.

Each job record includes the printer id and kind, job id and name, prepared filename and
size in bytes (the input file for simulation), source input label when known, estimates,
and UTC RFC 3339 times. Start
is the companion's Start-attempt time; end is when it observes the terminal result.
Duration is elapsed wall-clock seconds, including pauses, and is absent without a start.
History is polled while the server runs, also on requests and CLI commands. CLI simulation
results are archived before expired snapshots are removed. A restart preserves history.

A print that was started before a restart stays pending while its printer cannot be read:
switched off, out of reach, or not signed in yet. It gets its real outcome once the printer
answers, also after more restarts. For a print that finished while its printer could not be
read, the end time and duration are those of when Print saw the answer. A single
`unresolved_after_restart` record is written instead when the printer answers but the job
cannot be matched, or when the printer still cannot be read seven days after Start (and at
least ten minutes after the current run first looked). A Bambu job that was last seen printing
stays pending until its printer answers, however long that takes. This does not change tracked machine
state, authorize a control, or retry Start. Known active jobs stay tracked through normal
service expiry until a terminal outcome is observed.

Records contain metadata only: no file contents, credentials, confirmation values, backend
addresses, or local directory paths. Input labels are basenames, limited to 256 bytes;
URL-shaped labels are redacted. Bed-clear records contain printer identity, `bed_clear`,
and the acknowledgement time; job fields are null. No operator identity is collected.
History never restores bed clearance after a restart. History is best effort: a write
problem is logged and never blocks, delays, or changes a print action or status read.
Action-side writes use 64 background permits. Rejected work is retained for the next
history poll in a retry buffer capped at 5,000 tasks; beyond that cap history remains
best effort. Pending job records also remain available to polling. The retry buffer
is in memory only; restart recovery uses the last durable pending snapshot. The history command and API
route still report storage errors, so repair storage if the journal cannot be read.

Pending job metadata uses its own mutex and a separate `history-pending.json` file in the
service's private data folder. CLI state uses a matching `*.history-pending.json` file,
so CLI and service records do not overwrite each other's pending metadata. A background
writer coalesces serialized snapshots, keeping the newest when busy, and performs disk I/O after data locks are released;
it never holds the machine safety mutex. Stop reaches the backend before any bookkeeping,
even when a history write is stalled. A failed Stop still withdraws bed clearance.

Startup reloads the pending file and migrates a legacy `history` map from older safety
state. The legacy payload remains recoverable until the new file is synced, then the next
safety checkpoint omits it. An existing pending file is authoritative, including an empty
one, so old safety snapshots cannot resurrect finished jobs.
A damaged pending file is copied to `history-pending.damaged.json` when possible, and the
service starts without it. A failed copy is logged. Neither blocks printer actions.

The JSON Lines journal retains up to the newest **10,000 records**, including acknowledgements,
rotating sooner at 15 MiB when records hold several filament estimates. Each line is capped
at 32 KiB.
Writes append a complete line and sync it to disk. A torn final line is ignored on read
and removed before the next append. Rotation writes and syncs a replacement before an
atomic rename, preserving earlier complete lines if interrupted. An operating-system lock
on the private `history.lock` file serializes readers and writers across CLI and service
processes and releases automatically if a process crashes. Leave the lock file in place.
Other corrupt complete lines cause a storage error; they are never silently discarded.
Back up the data folder if longer retention is needed.

## Plugin API

```sh
dutchman-print --config config.toml serve --listen 127.0.0.1:8730 --data-dir private-jobs
```

On Ctrl-C or SIGTERM, `serve` follows [Service shutdown](#service-shutdown): allow
up to six seconds to exit and configure any service manager to wait at least ten seconds
before forcibly killing it.
CLI commands also close their connections after saving state.

`serve --log-file PATH` also keeps the service's messages in a file; see [Log file](#log-file).

The standalone [job API version 1 specification](print-api.md) describes the protocol for
clients and other servers. Errors are JSON objects with an `error` string and a 4xx or 5xx status. Basic authentication protects all routes
except `GET /healthz` when `DUTCHMAN_PRINT_PASSWORD` is set. The two routes for
[uploads from a slicer](#upload-from-a-slicer) take a printer's key instead.

| Route | Result |
|---|---|
| `GET /healthz` | `{"service":"dutchman-print","api":1,"version":"0.1.0"}`; service liveness and optional `last_save_failed_at` diagnostic |
| `GET /api/v1/printers` | Printer array, in config order |
| `POST /api/v1/confirmations` | Issue an observation-bound challenge; 201 |
| `GET /api/v1/jobs` | Prepared jobs that wait, newest first; optional `printer` |
| `POST /api/v1/jobs` | Raw 3MF, raw STL, raw sliced G-code, or multipart prepare; 201 with `{id, printer, name, state: "ready", estimate, progress, seconds_left}` |
| `GET /api/v1/jobs/{id}` | Current job |
| `GET /api/v1/jobs/{id}/preview.png` | PNG when the backend supplied one; otherwise 404 |
| `POST /api/v1/jobs/{id}/start` | Start a ready job |
| `POST /api/v1/jobs/{id}/cancel` | Cancel a ready, printing, or paused job |
| `POST /api/v1/printers/{id}/pause` | Pause the printer's active job |
| `POST /api/v1/printers/{id}/resume` | Resume its paused job |
| `POST /api/v1/printers/{id}/clear` | Acknowledge its checked, clear bed; 204 |

`POST /api/v1/jobs` accepts a raw 3MF body with `Content-Type: model/3mf` (or
`application/vnd.ms-package.3dmanufacturing-3dmodel+xml`), with `printer`, optional `name`,
and profile names as query parameters. Without `name`, raw uploads use `input.3mf`.
A raw STL body uses `Content-Type: model/stl` and the default name `input.stl`.
An [already sliced](#already-sliced-files) text G-code body uses `Content-Type: text/x.gcode` and
the default name `input.gcode`.
A binary G-code body uses `Content-Type: application/x-bgcode` and the default name `input.bgcode`.
SolidCraft’s host sends this form. Multipart uploads remain available for curl and scripts.

The multipart form takes exactly one `file` with a `.3mf`, `.stl`, `.gcode`, or `.bgcode` name and a `printer` ID. Optional fields
are `printer_profile`, `print_profile`, `filament_profile`, and `name`. Each text field is
nonempty plain UTF-8, at most 256 bytes. Duplicate or unknown fields are refused. Without
`name`, a sanitized uploaded filename is used as metadata. Long names are shortened
while preserving the `.3mf`, `.stl`, `.gcode`, or `.bgcode` ending; the stored input uses a companion-built path.
An explicit `name` still has the 256-byte text-field limit. A 3MF must be a zip with a `3D/*.model` part. [STL files](#stl-files) and [sliced G-code](#already-sliced-files) have their own checks. The
companion checks paths, entry counts, and actual expanded sizes before calling the backend.
An interrupted upload or unreadable multipart body returns HTTP 400; a local storage
failure returns HTTP 500. The simulator supplies previews only when slicing produces one.

Printer objects have `id`, `name`, `model`, required `controls`, and `state`: `idle`, `printing`, `paused`,
`attention`, `busy`, `error`, or `offline`. While printing or paused they may include `job_id`, `job_name`, `progress`
(0–1), `seconds_left`, `nozzle_temperature`, and `bed_temperature` (degrees Celsius).
Unavailable printer fields are omitted.

`controls` lists machine actions supported in configuration, independent of live state.
It contains `start`, `pause`, `resume`, `cancel`, `stop`, and `clear` where supported; `clear`
requires start support. `stop` includes jobs started elsewhere. Use this list to choose
which buttons to show; fresh state and confirmation still decide whether an action can run.
Unsupported challenges and action routes return 409 before reading printer status.

Job states are `ready`, `printing`, `paused`, `done`, `cancelled`, `failed`, and `ended`. Job `progress`
and `seconds_left` may be null. Estimate fields `seconds`, `filament_mm`, `filament_g`, and
`layers` are optional and omitted when unavailable. `note` says what was assumed about an STL,
which objects of a 3MF start above the others,
or what was not checked about an already sliced file, which also has `sliced: true`. Local preview paths are never returned.
Not found maps to 404, busy or refused to 409, unavailable/offline to 503, and backend failure
to 500. Backend error messages must never contain secrets.

Before each machine action, request a server-issued challenge with
`POST /api/v1/confirmations` and JSON `{"action":"start","printer":"workbench","job":"JOB_ID"}`.
Actions are `start`, `cancel`, `stop`, `pause`, `resume`, and `clear`; `job` is required for start
and cancel and omitted for printer actions. Issuance re-reads the printer and refuses
incompatible actions with 409. Success is 201 with `id`, `action`, `printer`, nullable `job`,
`summary`, `observed`, and `expires_at` (Unix seconds). `observed` contains normalized `state`,
nullable vendor `detail`, `job_id`, `job_name`, `progress` (fraction rounded down to a whole
percent), and `needs_clearing`.

| Message | What to do |
|---|---|
| `The service restarted. Ask for a new confirmation.` | Request and review a fresh challenge; confirmations from before restart cannot be reused. |
| `The printer changed since you confirmed. Ask for a new confirmation.` | Read fresh status, review the new summary, and confirm again. |
| `This confirmation is no longer available. Ask for a new confirmation.` | Request a fresh challenge; each confirmation expires and works only once. |
| `This job has no saved review. Prepare and review the job again.` | Prepare the job again and review it before confirming Start. |

Show the returned summary verbatim, for example:
`Start printing 'bracket' on Workbench MINI (idle, bed clear)?`.
The challenge expires after 60 seconds (`--confirmation-seconds`, 1–600).
Lifetimes and confirmation-header replay retention use elapsed time, so wall-clock
adjustments do not shorten or extend them. `expires_at` remains a Unix-time display
hint. After a service restart, obtain a fresh challenge; saved challenges cannot
be used again.
For SolidCraft, the plugin's read step fetches this challenge and returns its summary for
the host's own confirmation dialog. Only after the person approves that dialog does the
host attach a fresh `Plugin-Confirmation` header to the physical action step. That step
sends `{"confirmation":"CHALLENGE_ID"}` as JSON, or `?confirmation=CHALLENGE_ID` with an empty
body. Send the id once. Clear and Start require separate challenges and separate approvals.

Every machine route still requires exactly one `Plugin-Confirmation` header containing
64 lowercase hexadecimal characters. Missing, malformed, or duplicate headers and missing
challenge ids return 403. A challenge must be unused, unexpired, and match the action,
printer, job, and reviewed input digest. For Start and Clear, current state, vendor
detail, job identity, whole percent progress, and bed clearance must still match the
observation. The tracked job state must still match for job actions.
For Cancel, Stop, pause, and resume, progress and detail may change; the live job identity, name,
and optional file path must still match. The printer state must match too, except for Stop.
Expired, consumed, and pre-restart confirmations for Start, Cancel, Stop, pause, resume,
and queue dispatch report `sent: false` in API and command line JSON errors: nothing
was sent to the printer. Request and review a new confirmation.
An unused challenge from before a service restart returns 409 with
`The service restarted. Ask for a new confirmation.`
A changed observation returns 409 with
"The printer changed since you confirmed. Ask for a new confirmation." Invalid, expired, or consumed
challenges and reused header values also return 409. Obtain a new challenge and confirmation;
never automatically repeat Start after an [uncertain](#words-used-here) result.

The private data folder durably stores challenges and consumed ids until their expiry and
hashes of seen header values for at least ten minutes, across callers and restarts. Both
are consumed before attempting a backend action, including failed attempts. Header values
are never logged. Confirmation is separate from authentication. Standalone CLI prompts
and `--yes` create and consume the same observation-bound challenges internally.

Only one Start per printer runs at a time, rechecking fresh status after waiting; Stop never waits for it.
Printer commands are serialized separately for each printer. Uploads and command outcome
waits on one printer do not block another printer's status, confirmation review, or Stop.
Stop uses a separate command lock and can overtake its own printer's pending Start,
pause, or resume reply as well as its outcome wait;
the earlier request reconciles to the confirmed cancellation without resending a command.
A job cancelled during its upload or before the printer reports it live is cancelled as soon as it can be.
Start attempts are durably recorded before sending Start. Late status results cannot
replace a newer cancellation or restore a forgotten job.

## Farm page

While `dutchman-print serve` runs, open its address in a browser to see the whole farm, for example
`http://127.0.0.1:8730/`. `/farm` shows the same page. It works on a phone, a tablet, and a wide
screen, in light and dark.

- **Printers:** name, model, id, state in words, progress, time left, expected finish in local
  time, file name, preview picture, temperatures, and whether the bed needs a check. Printers that
  need attention or report an error come first; the others keep the order of the config.
  A preview appears only for jobs this service started, and only when the slicer made one.
- **Queue:** the first 50 entries in order, each with what it waits for.
- **History:** the last ten entries.

**The page only shows; it cannot start, stop, pause, or clear anything.** To stop a print, use Stop on
the printer, in SolidCraft, or run `dutchman-print stop PRINTER`.

It reads every 5 seconds while a printer prints and every 30 seconds otherwise, and not at all
while its tab is hidden. Each open page makes the service read its printers that often. When the
service does not answer, the last picture stays and the page says how old it is.

To open it from another device, let the service listen on your network and set a password:

```sh
export DUTCHMAN_PRINT_PASSWORD='choose-a-password'
dutchman-print --config config.toml serve --listen 0.0.0.0:8730 --data-dir private-jobs
```

Then open `http://ADDRESS:8730/` with this computer's IP address. The browser asks for the user
name (`dutchman` unless you set `--user`) and the password; the page never contains either. Anyone
with that password can also control jobs through the API, and plain HTTP does not hide it, so see
[Server settings and hardening](#server-settings-and-hardening) first.

Without a password, the page works only on this computer. When the service listens beyond it, the page
stays off, and the service says so when it starts.

To turn the page off, add this to the config and restart the service. Its addresses then answer 404:

```text
[server]
farm_page = false
```

## Service shutdown

You can stop the service cleanly from the moment it prints the address it listens on.

Stopping the service accepts no new requests and gives those already being answered, such as
a Stop or Cancel, up to five seconds to finish before it disconnects from the printers, all
within six seconds. A Stop confirmed just before shutdown still has its full four seconds. Shutdown itself sends no pause, cancel or
Start. A Start already sent can still have reached the printer; the next start of the service
reads the printer to settle it and never sends it again. Saved jobs stay available. Pending
history writes have only the time remaining within those six seconds; a history
problem never blocks shutdown. Check history after restarting if a write could not finish.
With `--log-file`, the last messages then get up to a quarter of a second to reach the file.

On Windows, Ctrl-C, Ctrl-Break, console window close, logoff, and system shutdown
request the same graceful shutdown. Each listener registers independently; an unavailable
listener does not disable the others or stop the service. Windows may allow only about
five seconds after console close, and logoff or system shutdown may allow less or deliver
no console notification in some environments. The six-second limit remains the service's
own budget, not a Windows guarantee: forced termination can cut short a confirmed Stop
or Cancel, printer disconnection, or history writes. Prefer Ctrl-C and wait for exit before
closing the console. After an interrupted shutdown, check printer status and saved history;
never assume a Stop succeeded or resend an uncertain Start.

When installing `serve` under a service manager or container runtime, give it at least
**ten seconds** after the graceful stop signal before a forced kill. Keep any longer
existing timeout. [`service-file`](#background-service-file) writes a systemd, launchd, or Windows
task file with these settings. The repository does not ship container definitions or Windows
service wrappers; apply these settings to your own deployment:

| Deployment | Stop settings |
|---|---|
| systemd | In `[Service]`, set `TimeoutStopSec=10s` (or longer) and `KillSignal=SIGTERM`. Remove any `ExecStop` command that forcibly kills the process before that timeout. |
| launchd | Set `<key>ExitTimeOut</key><integer>10</integer>` (or longer) in the plist; let launchd send SIGTERM before its forced kill. |
| Docker / Compose | Use `STOPSIGNAL SIGTERM` in a Dockerfile and `docker stop --time 10` (or longer); in Compose set `stop_signal: SIGTERM` and `stop_grace_period: 10s` (or longer). Run `serve` as the container's main process, or use an entrypoint that forwards SIGTERM. |
| Windows service wrapper | Configure the wrapper to deliver Ctrl-C to `serve`, then wait at least ten seconds before terminating it. `serve` is a console program, not a native Windows service; the wrapper must relay the stop request. |

Use the manager's normal stop command and wait for process exit before restarting.
Avoid immediate forced termination such as SIGKILL or `docker kill`: it skips the
six-second shutdown and can interrupt a confirmed Stop or Cancel already in flight.

## Run the service in the background

The quickest way is [`service-file`](#background-service-file): it writes the file for your system
with your own paths and shows the commands to use it. The examples after it do the same by
hand. They start `serve` when you log in, or at boot on Linux. They are starting points: they
have not been tested on every system. Change the paths to match yours before using them.

Before you install one:

1. Put `dutchman-print` in a permanent place, and give the slicer `path` in your config file
   in full. Background programs often get a shorter `PATH` than your terminal.
2. Keep the config file private: `chmod 600` on Linux and macOS, or a folder only your account can
   read on Windows. Printer keys and passwords belong in that file, never on the command line,
   where other programs can see them.
3. Run the same `serve` command once in a terminal and fix anything it reports. Press Ctrl-C to
   stop it; only one server can use a data folder.

Each example uses a permanent data folder. The default one is in the system temporary folder,
which a restart can empty. [Move, back up or remove an install](#move-back-up-or-remove-an-install)
says what the data folder and config file hold.

**Stopping the service does not stop a print.** The printer carries on without it. The
service finishes requests it is already answering, such as a confirmed Stop, and exits within
six seconds, so the Linux and macOS examples wait ten before forcing it. A job still being
prepared has to be prepared again. To end a print, use [Stop](#stop-read-this-first) first.

**Restarting never sends Start again.** This also holds after a crash or a power cut. The
service reloads its saved jobs and compares them with what each printer reports. Queued
jobs wait for you to confirm them. If Start was being sent when the service ended, the
printer may have received it: look at the printer before doing anything else. After any restart,
check the bed and acknowledge it again, and ask for new confirmations.

To check that the service is up, on any system:

```sh
dutchman-print status --server http://127.0.0.1:8730
```

### Background service file

`dutchman-print service-file` prints a ready file that starts `serve` when you sign in and
starts it again after a failure. Give it the same options and environment you use for `serve`:

```sh
dutchman-print --data-dir ~/print-data service-file --output dutchman-print.service
```

| Flag | Meaning |
|---|---|
| `--for` | `systemd` (Linux), `launchd` (macOS), or `windows-task`; defaults to this system |
| `--listen ADDRESS` | Address for `serve`; defaults to `DUTCHMAN_PRINT_LISTEN`, then `127.0.0.1:8730` |
| `--log-file PATH` | Keep the service's messages in this file; see [Log file](#log-file) |
| `--output FILE` | File to write; otherwise standard output |
| `--force` | Replace an existing file |

The file has the full paths of the program, config, and data folder, and the listen address,
found the way `serve` finds them. Write the file again after moving any of them. Use full
paths inside the config too, because a service does not start in your folder. Choose
`--data-dir`: the default is in the temporary folder, which the system can empty.

Print only writes the file. The commands to install, start, read logs, and remove the service
go to standard error, for you to run. None of them needs an administrator command:

| System | Install and start | Logs or state | Stop and remove |
|---|---|---|---|
| systemd | Copy to `~/.config/systemd/user/`, `systemctl --user daemon-reload`, `systemctl --user enable --now dutchman-print.service` | `journalctl --user -u dutchman-print.service -f` | `systemctl --user disable --now dutchman-print.service`, then delete the file |
| launchd | Copy to `~/Library/LaunchAgents/`, `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dutchman-print.plist` | `tail -f ~/Library/Logs/dutchman-print.log` | `launchctl bootout gui/$(id -u)/dutchman-print`, then delete the file |
| Windows task | `schtasks /Create /TN dutchman-print /XML "dutchman-print.xml"`, `schtasks /Run /TN dutchman-print` | Print's window; `schtasks /Query /TN dutchman-print /V /FO LIST` | Ctrl-C in Print's window, then `schtasks /Delete /TN dutchman-print` |

With `--log-file`, the file gets that option with the full path, and the commands show how to
read it:

- systemd: `tail -F PATH`. The journal has the same messages.
- launchd: `tail -F PATH`. The plist then has no `StandardOutPath` or `StandardErrorPath`, so
  each message is stored once and the size stays limited; launchd's own file never stops
  growing. If Print refuses its options, nothing is stored: run the command in a terminal.
- Windows task: `Get-Content -LiteralPath 'PATH' -Encoding UTF8 -Tail 100` in PowerShell.
  Without `--log-file`, messages are lost when Print's window closes.

On Linux the service stops when you sign out unless you run `loginctl enable-linger`, which
some systems restrict. On Windows, Print runs in a window: stop it with Ctrl-C there and wait
for it to close. Closing the window or signing out also asks it to stop cleanly,
but Windows may end it sooner; see [service shutdown](#service-shutdown).

`service-file` refuses to replace an existing file unless given `--force`, as `init` does. A
path with a control character, or one that is not plain text, is refused and nothing is
written. systemd does not accept a program path with a quote or backslash. For a Windows task,
a path containing `$(` or more than one `%` is not supported yet, because Windows would replace
part of it.

#### Service password

The file never holds a key or password. Printer credentials stay in the private config.
If you use `DUTCHMAN_PRINT_PASSWORD`, give it to the service yourself:

- systemd: put `DUTCHMAN_PRINT_PASSWORD=...` in a file only you can read (`chmod 600`). Run
  `systemctl --user edit dutchman-print.service` and add `[Service]` and
  `EnvironmentFile=/full/path/to/that/file`. Then restart the service.
- launchd: write a script only you can read that sets and exports the variable, then uses
  `exec` to run the command from `ProgramArguments`. Replace the entries in
  `ProgramArguments` with `/bin/sh` and the script's full path.
- Windows: add `DUTCHMAN_PRINT_PASSWORD` to your user environment variables in Windows
  settings, then sign out and in.

Other variables set in your terminal do not reach the service either. For
`DUTCHMAN_PRINT_USER` and `DUTCHMAN_PRINT_PUBLIC_ORIGIN`, add `--user` or `--public-origin`
after `serve` in the file; `service-file` reminds you when one is set.

### Log file

`serve` writes its messages to its window. To keep them, name a file:

```sh
dutchman-print --data-dir ~/print-data serve --log-file ~/print-data/print.log
```

Each message still goes to the window, and to the file as one line that starts with the time
in UTC.

- **Private values.** Keys, including those for slicer uploads, passwords, access codes, serial
  numbers, and printer addresses from the config, and the service password, become `[redacted]`.
  Values shorter than four characters are hidden only as whole words. Printer ids and job ids
  stay.
- **Who can read it.** Only your account on Linux and macOS (mode `0600`). On Windows the file
  has the same access rules as its folder, so choose a folder only you can read.
- **Size.** At 5 MB the file is renamed to `PATH.1`, replacing the older one, and a new file
  starts. There are never more than these two. A restart adds to the same file.
- **Problems with the file.** A full disk, a removed folder, or a slow drive never delays Stop,
  Cancel, or a save, and never ends the service. Print leaves out what it cannot save, says so
  once in its window, and writes how many messages were not saved when the file works again.
- **Stop.** `action=stop` means the printer confirmed it. `action=stop-not-confirmed` means it
  did not: look at the printer.
- **Refused paths.** `serve` ends before it contacts a printer if the path is a folder, a link,
  or Print's config. In the data folder the name must end in `.log`, and subfolders are
  refused, because Print keeps its own files there. `PATH.1` must not be a folder or a link.

If the config cannot be used, the file only says so: run `dutchman-print config-check` for the
reason.

#### What to attach to a bug report

Start with [When something doesn't work](#when-something-doesnt-work) and attach a
reviewed `doctor --report FILE.txt` report before collecting raw diagnostic files.

1. The log file, and `PATH.1` if the problem is older. Read them first and remove anything you
   do not want to share, such as printer ids.
2. The Print version (`--version`) and the output of `dutchman-print config-check`.
3. What you did, what the printer did, and the time, with your time zone.

Never attach the config file or the data folder: they hold keys, job names, and your models.

### Linux: systemd user unit

Save this as `~/.config/systemd/user/dutchman-print.service`. systemd replaces `%h` with your
home folder.

```ini
[Unit]
Description=Dutchman Print
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
ExecStart="%h/.local/bin/dutchman-print" --config "%h/.config/dutchman-print/config.toml" serve --listen 127.0.0.1:8730 --data-dir "%h/.local/share/dutchman-print"
# To ask for a password, remove the # below and create the file:
# EnvironmentFile=%h/.config/dutchman-print/serve.env
KillSignal=SIGTERM
TimeoutStopSec=10s
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

```sh
mkdir -p ~/.local/share
mkdir -m 700 ~/.local/share/dutchman-print
systemctl --user daemon-reload
systemctl --user enable --now dutchman-print
loginctl enable-linger
```

The last command starts the service at boot; without it, the service runs only while you are
logged in. `systemctl --user stop dutchman-print` stops it, and
`journalctl --user -u dutchman-print` shows its messages. systemd restarts it after a crash, but
gives up after five starts in a minute, for example because of a config mistake. Fix the
mistake, then run `systemctl --user reset-failed dutchman-print` and start it again.

For a password, put `DUTCHMAN_PRINT_PASSWORD=...` in `serve.env` and run `chmod 600` on that file.

### macOS: launchd agent

Save this as `~/Library/LaunchAgents/dutchman-print.plist`. Replace `YOU` with your
account name; launchd does not expand `~`.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dutchman-print</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/YOU/bin/dutchman-print</string>
    <string>--config</string>
    <string>/Users/YOU/Library/Application Support/dutchman-print/config.toml</string>
    <string>serve</string>
    <string>--listen</string>
    <string>127.0.0.1:8730</string>
    <string>--data-dir</string>
    <string>/Users/YOU/Library/Application Support/dutchman-print/data</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ExitTimeOut</key><integer>10</integer>
  <key>StandardErrorPath</key><string>/Users/YOU/Library/Logs/dutchman-print.log</string>
</dict>
</plist>
```

```sh
mkdir -m 700 ~/Library/"Application Support"/dutchman-print/data
chmod 600 ~/Library/LaunchAgents/dutchman-print.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dutchman-print.plist
```

The agent starts when you log in. `launchctl bootout gui/$(id -u)/dutchman-print` stops it.
launchd starts it again after a crash or an error, and keeps trying: if it does not come up, read
the log file, which grows until you delete it.

For a password, do not put it in the plist. Write a script only you can read (`chmod 600`):

```sh
export DUTCHMAN_PRINT_PASSWORD='your password'
exec "$HOME/bin/dutchman-print" \
  --config "$HOME/Library/Application Support/dutchman-print/config.toml" \
  serve --listen 127.0.0.1:8730 \
  --data-dir "$HOME/Library/Application Support/dutchman-print/data"
```

In the plist, replace the entries in `ProgramArguments` with `<string>/bin/sh</string>` and a
`<string>` holding the script's full path. Then load the agent again.

### Windows: Task Scheduler

Run this in PowerShell as the user who will print. If Windows refuses to register the task, open
PowerShell as administrator under the same account.

```powershell
$exe = "$env:LOCALAPPDATA\Programs\dutchman-print\dutchman-print.exe"
$config = "$env:APPDATA\dutchman-print\config.toml"
$data = "$env:LOCALAPPDATA\dutchman-print"
$user = "$env:USERDOMAIN\$env:USERNAME"
$arguments = "--config `"$config`" serve --listen 127.0.0.1:8730 --data-dir `"$data`""
$action = New-ScheduledTaskAction -Execute $exe -Argument $arguments
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName "dutchman-print" -Action $action -Trigger $trigger -Settings $settings
Start-ScheduledTask -TaskName "dutchman-print"
```

The time limit of zero matters: by default Task Scheduler ends a task after three days.

`serve` runs in a console window. To stop it, press Ctrl-C in that window and wait for it to
close. Closing the window or logging off also asks it to stop cleanly, but Windows may end it
sooner. Choosing End in Task Scheduler can cut it off at once. Either way, a Stop you have just
confirmed may not go out: check the printer. This example does not restart the
service after a crash; run the `Start-ScheduledTask` line again.

For a password, add `DUTCHMAN_PRINT_PASSWORD` under "Edit environment variables for your
account" in Windows settings, then log off and on. Do not put it in the task's arguments.

### Turn off automatic starting

These commands also stop the service. They leave your config file and data folder alone.

- Linux: `systemctl --user disable --now dutchman-print`, then delete
  `~/.config/systemd/user/dutchman-print.service`.
- macOS: `launchctl bootout gui/$(id -u)/dutchman-print`, then delete
  `~/Library/LaunchAgents/dutchman-print.plist`. If you only run the command, the service
  starts again at your next login.
- Windows: press Ctrl-C in the service's window and wait for it to close, then run
  `Unregister-ScheduledTask -TaskName "dutchman-print"` in PowerShell.

## Move, back up or remove an install

Print keeps everything in two places:

- **The config file**, `config.toml` unless you chose another with `--config`. It can hold printer
  passwords, API keys and access codes.
- **The data folder**, the one you pass as `--data-dir`. It holds your jobs, queue, history and
  safety records, including the private designs in them. [Saved service state](#saved-service-state)
  lists every file. Without `--data-dir` or `DUTCHMAN_PRINT_DATA` it is in the system temporary
  folder, which a restart can empty, so choose a permanent folder first.

### Back up

The `backup` command has three subcommands: `create`, `check`, and `restore`.
Use `backup create`, `backup check`, and `backup restore` to keep the data folder in one
private file. These commands contact no printer and run no slicer. Choose a backup file
outside the data folder, with a name that does not already exist:

```sh
dutchman-print --data-dir "$HOME/print-data" backup create farm.print-backup
dutchman-print backup check farm.print-backup
dutchman-print backup check farm.print-backup --json
```

`backup create` includes queue entries, tracked jobs, history, safety checkpoints,
confirmation records, Stop receipts, and staged print files, including the files queued jobs
still need. The active config is excluded from the data copy even when stored inside that folder.
It includes other regular files too and labels unfamiliar files `unrecognized`
in the index and check output. Result logs (`results.jsonl` and `result-context.jsonl`),
folder records (`inbox-*.json`), and `care.json` are recognized state files when present.
It also includes `statistics.json`, `statistics-recovery.json`, `spools.json`,
`mqtt-discovery.json`, `messages-*.json` and their rate and result files, `cost-*.json`,
`kept-files` (index and contents), `projects` (including links), and slot choices inside
`safety.json` and saved job options. Access names, roles, and printer limits live in the
config and are included only with `--with-config`; their credentials must be entered again.
Kept-file recipe paths and project review data-folder paths are relocated on restore.
External project manifests and source models are not copied: keep a separate private
backup, restore those files, and review `[projects].folder` before queueing more parts.
All regular files in the data folder are private backup contents, including unrecognized
files. Keep standalone credential files outside that folder.
It omits every top-level file ending in `.lock` or `.new`, without opening it;
files with those endings inside job folders are kept. It reads the folder without taking printer-action or save locks,
checks that every file and the file list stayed unchanged, and retries up to three times.
If the folder keeps changing, stop the service and let other Print commands finish, then
try again. Stopping the service does not stop a running print on the printer.

`backup check` reads every payload, compares its size and SHA-256 hash, and reports the file
index, tracked-job and queue counts, and history count and date range. It also checks that queued jobs and their staged files
are present together. It writes nothing.
A hash detects damage; it does not prove who made the backup. Keep a trusted copy private.

The config is omitted unless you use `--with-config`:

```sh
dutchman-print --config config.toml --data-dir "$HOME/print-data" backup create farm-with-config.print-backup --with-config
```

That option includes `backup-config.toml`, with printer API keys, passwords, access codes,
endpoint URLs and proxy URLs removed. URLs are omitted entirely so credentials and keys in
URL paths or query strings cannot survive. Slicer upload keys are removed and upload is
turned off. Notification programs and arguments are omitted because they may hold secrets.
Camera URLs, users and passwords, MQTT passwords and password-file references,
message destinations, tokens and credential-file references, and access password hashes
and password-file references are removed too. Role names and limits remain for review.
Any other value containing a URL is cleared. The command and index list the settings to
enter again. Review this config before using it; missing credentials can prevent it from
passing `config-check` until you enter them.

A backup does **not** include printer storage, firmware, the installed slicer, external slicer
profiles, certificates or keys named by the config, or files outside the data folder. It does
not include service-manager settings or a password supplied through the environment (even
if kept in a separate `serve.env` or plist). Copy those separately and keep them private.
A restored config's paths to external files still need review.

Creation uses Print's storage limits: by default, 200 MiB per file and 10 GiB total
payload. The standalone command uses these defaults; integrations can supply their
configured storage limits when creating a backup.
Checking and restoring use fixed ceilings of 64 GiB per file and 1 TiB total payload;
creation also respects those ceilings so its backups can be read back. Print copies and
hashes print files and other uninterpreted files with a fixed 64 KiB buffer, rather than
loading a file into memory. A creation refusal names the input and the limit; move files
you no longer need out of the data folder before trying again.

Other limits are 32,768 files and folders, 16 path components, 512 bytes per relative name,
and a 16 MiB index. Interpreted JSON records are limited to 16 MiB, 1,000,000 structural
tokens and 1 MiB per string to bound memory. History is limited to 10,000 records,
3,072 bytes per line, and 30,730,000 bytes in total. Links, special files, and names that
cannot be restored portably are refused. A backup is written privately beside the destination, then published atomically
without replacing an existing file. Linux uses a no-replace rename; other systems require hard links for publication.
On Unix its mode is 600. No compression or new dependencies are used.

The documented container version 1 is eight bytes `DPRINT1\n`, an unsigned little-endian
64-bit JSON-index length, that many UTF-8 JSON bytes, then each file's raw bytes in index
order. The index has `format_version`, `print_version`, `created_at`, `source_data_dir`,
`files` (each with `name`, `size`, SHA-256 `hash`, and `kind`), and `reenter` setting names.
`source_data_dir_given` is added when Print was given that folder in another form, for example
through a link, because saved jobs then use that form.
No padding or trailing bytes are allowed. This is a local command report, not a job API change.

As a manual fallback, stop the service and let other Print commands finish, then copy the
whole data folder and private config. Copy external profiles and credentials separately.
Keep both kinds of backup where only you can read them.

### Move to another computer

1. Make and check a backup as above. On the old computer, turn off
   [automatic starting](#turn-off-automatic-starting). Never let two computers control the
   same printer. Stopping the service leaves a running print running on the printer.
2. Install Print and your slicer on the new computer. Copy external profiles, certificates,
   service settings and credentials separately.
3. Restore into a new or empty folder. A folder with any contents, including a service lock,
   is refused. `--data-dir` is required (or set `DUTCHMAN_PRINT_DATA`):

   ```sh
   dutchman-print backup restore farm.print-backup --data-dir "$HOME/restored-print-data"
   ```

   Restore verifies the entire backup before writing any files, then builds the restored
   folder privately beside its destination. Failure leaves no half-restored data folder.
   Parent folders must already exist; links in parent paths are resolved first, so normal
   folders under `/var` or `/home` and your own folder aliases work. The final destination
   itself must not be a link. Creation and publication stay in that resolved parent even
   if an alias changes during restore. Saved paths inside the old data folder move to the new
   folder. External file paths and CLI state names tied to a config path do not move; with a
   different config path, CLI commands can show an empty job list. Prepare a job again if needed.
4. If included, review `backup-config.toml` in the restored folder, enter the listed settings
   again, and copy it to your usual private config location. Otherwise supply your separate
   config. Correct paths, then start Print using the restored data folder.
5. Read each printer's status. Look at each bed, then confirm that it is clear.

After restore, Print says: "Jobs printed after this backup was made are listed as waiting
again, so check the queue before starting anything; nothing starts by itself."
A restore counts as a restart: Print never sends Start again by itself. Bed acknowledgements
are gone. A queue entry whose Start might have been sent retains its attempt mark and needs
reconciliation. Pending Stop confirmations are not sent again, and old confirmations no
longer work. Tracked running prints remain tracked; restoring does not restart their motors
or stop them. [Run the service in the background](#run-the-service-in-the-background) explains
what else to expect after a restart.

### Go back to an older version

Make a backup first. An older version ignores saved fields it doesn't know and can drop them when it
saves. If it refuses a file, go back to the newer version or restore the backup.

### Remove Print

1. Check that no print you still want to follow is running. Removing Print neither stops a print nor
   deletes files on the printer; see [Stop a printer and clean staged files](#stop-a-printer-and-clean-staged-files).
2. Stop the service, wait until it has exited, and remove its
   [automatic start entry](#turn-off-automatic-starting).
3. Delete the program and any integration you installed.
4. Delete the config file and the data folder only if you no longer need the passwords, jobs, queue and
   history in them.

Don't delete `safety.json`, `confirmations.json` or lock files such as `serve.lock` to repair an
install; see [Damaged private state](#damaged-private-state).

## Server settings and hardening

| Option | Environment | Default |
|---|---|---|
| `--config FILE` | `DUTCHMAN_PRINT_CONFIG` | Platform path above |
| `--listen ADDRESS` | `DUTCHMAN_PRINT_LISTEN` | `127.0.0.1:8730` |
| `--data-dir DIR` | `DUTCHMAN_PRINT_DATA` | `dutchman-print` in the system temporary folder |
| `--user NAME` | `DUTCHMAN_PRINT_USER` | `dutchman` |
| | `DUTCHMAN_PRINT_PASSWORD` | None; environment only |
| `--clearance-interval-seconds N` | | 5; range 2–30 |
| `--clearance-expiry-minutes N` | | 15; range 1–120 |
| `--confirmation-seconds N` | | 60; range 1–600 |
| `--public-origin ORIGIN,...` | `DUTCHMAN_PRINT_PUBLIC_ORIGIN` | None |

- Set a password unless everyone who can reach the service may read job names and control
  jobs. Listening beyond loopback without a password prints a warning. Use an HTTPS reverse
  proxy when basic authentication crosses an untrusted network; keep the companion port private.
- Every POST and DELETE checks `Sec-Fetch-Site`, `Origin`, and `Referer`, in addition to login.
  Machine actions also require confirmation. Cross-site requests are refused. Origin and Referer must match Host including its port,
  or an exact configured public origin. Requests without these headers, as programs send them, are allowed. Preserve
  Host through a proxy or set `--public-origin`. A proxy that replaces Host must send an IP address.
- Except for uploads, a POST or DELETE with a body must be `application/json`, so a plain web form is
  refused with 415.
- Without a password, the service answers only when it is addressed by an IP address, `localhost`, the
  computer's own name (also with `.local`, `.lan`, `.internal`, or `.home.arpa`), or a
  `--public-origin`. When it listens beyond this computer, any `NAME.local` works. For another name,
  such as one from your router or VPN, set a password or `--public-origin`; the IP address always works. A web site could otherwise point its own name at your computer and use the
  service through your browser. Other names get a 403. Uploads with a slicer's key are not affected.
- Responses use the shared security headers and `Cache-Control: no-store`. Cross-origin reads are
  not enabled. Config credentials and confirmation values never appear in reports or logs.
- The private data folder uses the shared folder checks: new folders use mode 0700 on Unix; an existing
  folder must belong to the current user, have no group or other write permission, and be a
  directory rather than a symbolic link. Keep the folder private: it contains designs and names.
- The upload defaults match Web: 200 MiB per file, four in-flight uploads, two backend
  preparations, 5,000 zip entries, 2 GiB expanded bytes, 10 GiB stored data, and at least
  1 GiB free space on Unix. Storage admission is checked before new jobs. Failed uploads
  are removed. Service jobs expire after one hour; files are also cleaned periodically.
- The service bounds saved jobs to 5,000 and remembered confirmations to 10,000. When full,
  it refuses new work until space is available. Simulation state is local to each process;
  CLI snapshots are separate from service jobs.

Backend authors implement the asynchronous `backend::Backend` trait in
[`crates/dutchman-print/src/backend.rs`](../crates/dutchman-print/src/backend.rs). Slicing belongs inside `prepare`, which receives the
job ID, private 3MF, STL, or G-code path, printer ID, and profile names. `check_stl` and `check_gcode`
refuse STL files and sliced G-code unless a backend accepts them. Typed errors distinguish not found,
busy, refused with a message, unavailable/offline, and failed. The simulated implementation
accepts a clock so lifecycle tests can advance time without sleeping.

### Flatpak manual check

Keep job folders under your home folder, where the Flatpaks have filesystem access.
A host `/tmp` folder is separate from the Flatpak's `/tmp`. Set `TMPDIR` to a private
folder below home before starting the companion or a manual check.

Some Prusa Flatpak entrypoints start a background theme helper that keeps diagnostic
pipes open after slicing. If preparation times out after producing G-code, use a launcher
that selects the CLI directly, and set `slicer.path` to that executable script:

```sh
#!/bin/sh
exec flatpak run --unshare=network --nodevice=all --command=prusa-slicer com.prusa3d.PrusaSlicer "$@"
```

For Orca, replace the command with `orca-slicer` and the app ID with the installed Orca ID.
The script disables networking and device access. When using a custom Orca launcher,
set `slicer.datadir` explicitly because its filename no longer identifies the Flatpak.
Orca presets available only in the application bundle must be installed into the selected
data folder's `system` tree first, with their vendor manifests and inherited presets.

The ignored `real_slicer` test builds a 20 mm cube 3MF and checks G-code and sliced 3MF
output with system printer, print and filament profiles. It uses isolated temporary data
and the CLI launchers above. It requires Linux system Flatpaks at
`/var/lib/flatpak/app`, their bundled presets, and `flatpak` and `timeout` on PATH:

```sh
mkdir -p "$HOME/Documents/diag-print-lead/slicer/tmp"
DUTCHMAN_PRINT_REAL_SLICER=prusaslicer buildq run dutchman /path/to/print -- \
  cargo --config 'env.TMPDIR="/absolute/home/path/Documents/diag-print-lead/slicer/tmp"' \
  test -p dutchman-print --locked -- --ignored real_slicer --nocapture
```

Repeat with `DUTCHMAN_PRINT_REAL_SLICER=orcaslicer`. The test prints parsed estimates and
requires positive time, length and weight. Its preset names come from installed preset
data. To print the installed CLI help instead, also set
`DUTCHMAN_PRINT_REAL_SLICER_HELP=1`.

PrusaSlicer 2.9.6 passed with `Original Prusa MINI & MINI+`, `0.20mm QUALITY @MINI`,
and `Prusament PLA`: 1,439 seconds, 1,248.1 mm and 3.72 g for both output kinds.
The temporary Prusa data folder registers the MINI model and PLA filament in
`PrusaSlicer.ini`; copying a vendor bundle alone leaves default printer and filament
presets selected. Set up the required printer and filament in PrusaSlicer before using
your own data folder.

For OrcaSlicer, `scripts/try-real-orcaslicer.sh` repeats most of the tries behind
[What OrcaSlicer's command line needs](#what-orcaslicers-command-line-needs). It makes its own
shapes, presets folder, and data folder, contacts no printer, and gives the Flatpak no network:

```sh
scripts/try-real-orcaslicer.sh /path/to/dutchman-print all
```

Use `slice`, `plates`, or `refusals` instead of `all` for one part. Set `ORCA` and `ORCA_PROFILES`
for an installation that is not a Flatpak.

Set `DUTCHMAN_PRINT_REAL_SLICER_KEEP=1` to retain the temporary model, preset copies,
resolved settings and output for inspection. Orca's effective settings are exported as
`effective.json` in that folder.


## PrusaLink

An optional `proxy = "http://proxy-host:3128"` in the printer table routes HTTP
and HTTPS connections through a CONNECT proxy. HTTPS still verifies the printer
certificate and hostname; login and API key authentication work as with direct connections.
See [Forward proxies for printers](#forward-proxies-for-printers) for proxy authentication.

Embedded PrusaLink runs in MINI/MINI+, MK4, XL, and CORE One firmware. Pi-hosted
PrusaLink runs on a Raspberry Pi connected to older printers such as MK3S/MK3S+ and
MK2.5S. Both use `kind = "prusalink"`; configure the address of the printer or Pi.

Controls: `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.

Configure each printer explicitly. Dutchman does no network discovery. Use its local HTTP
address or an HTTPS reverse proxy address, without credentials, a path, or a query string.
HTTPS verifies the certificate against system trust and verifies the hostname. Redirects
are refused. Keep printer HTTP traffic on a trusted private network.

```toml
[backend]
kind = "printers"

[slicer]
kind = "prusaslicer"
# path = "/path/to/prusa-slicer"
timeout_seconds = 600

[[printers]]
kind = "prusalink"
id = "mini"
name = "Workbench MINI"
model = "Original Prusa MINI & MINI+"
sliced_for = ["MINI", "MINIIS"] # the names that sliced files give this machine
# build_volume = [180, 180, 180] # refuse files that extrude outside it
url = "http://printer.local"
api_key = "REPLACE_WITH_YOUR_PRINTER_KEY"
printer_profile = "Original Prusa MINI & MINI+"
print_profile = "0.20mm QUALITY @MINI"
filament_profile = "Generic PLA"
```

For an MK3S attached to a Raspberry Pi, use the same backend and slicer tables above,
with this printer entry instead. Use the login created during PrusaLink setup:

```toml
[[printers]]
kind = "prusalink"
id = "mk3s"
name = "Workbench MK3S"
model = "Original Prusa i3 MK3S"
url = "http://prusalink.local"
username = "REPLACE_WITH_YOUR_PRUSALINK_USERNAME"
password = "REPLACE_WITH_YOUR_PRUSALINK_PASSWORD"
nozzle_diameter = 0.4 # physically check the installed nozzle
# storage = "local" # needed only when automatic selection is ambiguous
printer_profile = "Original Prusa i3 MK3S & MK3S+"
print_profile = "0.20mm QUALITY @MK3"
filament_profile = "Generic PLA"
```

`GET /api/v1/storage` determines the upload target. Automatic selection requires exactly
one available, writable storage. When several are writable, set `storage` to the path name
without slashes (`local`, for example), rather than the translated display name. An override
must still be available and writable. Missing or insufficient reported free space blocks
upload; free space never resolves an ambiguous choice. No storage name is assumed.

`init` accepts `--storage` and `--nozzle-diameter` and asks optional questions for both.
For a Pi, for example: `dutchman-print init --kind prusalink --url http://prusalink.local
--username workshop --nozzle-diameter 0.4 --storage local --secret-stdin < password.txt` (on one line).
Select the installed MK3S presets rather than accepting the MINI preset defaults.

Use either `api_key` (`X-Api-Key`) or both `username` and `password` (HTTP Digest), never
both forms. For MK4 and XL, Prusa documents `maker` as the default Digest username and
the API key as its password. Pi-hosted i3 installations use their PrusaLink login.
Digest supports MD5 and MD5-sess, with `auth` protection or older challenges without qop;
unsupported challenges are refused. Credentials stay in the private config.

On MINI, find the key in **Settings → Network → PrusaLink → Current API Key**. For
Pi-hosted PrusaLink 0.7.0 and later, Prusa documents the key under Prusa Connect's Settings;
older versions show it in the setup wizard. A configured local key requires no cloud account
to use Dutchman. Check the installed firmware's authentication options in Prusa's
[connection guide](https://help.prusa3d.com/guide/sending-files-from-prusaslicer-to-prusalink_222961)
and [troubleshooting guide](https://help.prusa3d.com/article/prusalink-troubleshooting_304411).

Commission the configured profiles for the actual model, build volume, nozzle, toolhead,
material, and plate before use. All three profiles are required; per-job profile changes are
refused if they differ from that printer's configuration. Multi-material slot assignments
are not supported yet: printers reporting MMU or omitting its capability are refused. PrusaLink does not provide a
universal live contract for loaded material, plate, or build volume. Check those physically
against the configured presets before confirmation; Dutchman cannot detect an unreported
physical change. This backend is intended for commissioned single-material setups.

Preparation reads status and machine information, then slices locally to text G-code.
Pi-hosted PrusaLink uses text G-code. Dutchman also keeps text output for embedded printers: a
`.bgcode` file is uploaded only when you give Print one that is
[already sliced](#already-sliced-files). An explicit false or
invalid `upload-by-put` capability is refused; legacy upload APIs are not used.
Missing serial or firmware blocks preparation. If the printer omits its nozzle diameter,
set `nozzle_diameter` in private config to the physically installed size; without either
value preparation is refused. A reported diameter takes precedence over config, and an
invalid reported value is refused. Printer type and capability fields may differ between
families; the complete information and version responses are bound to the reviewed job.
The resolved profile's
`nozzle_diameter` is read from PrusaSlicer's output G-code comments in the first and last
256 KiB. Missing, conflicting, or multiple-nozzle settings are refused. Before upload the
profile diameter must match `/api/v1/info` `nozzle_diameter` or its configured fallback;
a mismatch names both diameters.
Fit a matching nozzle or slice with the matching profile. No mismatch override is offered.
Before upload and again before Start, Dutchman requires fresh `IDLE` or `READY` status,
with no job or transfer reported. `BUSY`, `ATTENTION`, terminal, unknown, and unavailable
states block Start. ATTENTION reports `attention` (waiting for a person); BUSY reports
`busy` (a non-print operation). Start, clear, and resume are refused in both states.
Pause requires printing and resume requires paused; cancel remains available for a
matching tracked job in attention. Status reads have a four-second deadline. Control
requests allow 15 seconds. One keep-alive HTTP connection per printer is reused for reads, with
cached Digest challenges and incrementing nonce counts. A request refused with a stale
Digest nonce (401 with `stale=true`) was not acted on, so it is resent once with the new
nonce, commands included. Reads also retry once on an idle socket the printer has closed;
any other failure of a command is final and it is never resent.
Uploads and controls always open a fresh connection, so a socket the printer closed while
idle cannot make a Stop or another command fail before it reaches the printer. Commands poll matching status for
25 seconds for start/stop and 10 seconds for pause/resume, announcing pending on stderr
before reporting an unconfirmed outcome. Missing estimates stay absent;
authentication failures appear separately in the safe availability detail.

Dutchman checks prepared input and G-code bytes, configured profiles, machine information,
and firmware against the preparation review. It selects available writable storage with enough
reported free space, uploads without overwrite or automatic printing, and checks the stored
file's name, print-file type, and size. Uploads stop after 30 seconds without transport
progress; continuing transfers have no fixed total deadline. Failed or [uncertain](#words-used-here) uploads
and failed stored-file validation delete the staged file before returning an error. If cleanup
is not confirmed, inspect storage and remove it before preparing again. These failures never
send Start. Start is sent once and confirmed by fresh status matching the intended file and job.
A lost reply or conflict requires reconciliation through status; Start is never automatically
retried. Pause, resume, and cancel re-read and verify the live job ID before sending a command.
Only explicit matching terminal reports establish done, cancelled, or failed; idle alone never
proves success. When an attempted execution is no longer live on an idle printer, the
job becomes terminal `ended` (outcome unknown), unless FINISHED or STOPPED was seen,
which establish `done` or `cancelled`. BUSY never moves a tracked job back to printing.
The endpoint contract comes from Prusa's
[public API documentation](https://github.com/prusa3d/Prusa-Link-Web/blob/master/spec/openapi.yaml).

Check the bed before starting, then acknowledge and start within the same CLI run:

```sh
dutchman-print print part.3mf --printer mini --bed-clear --yes
```

Without `--yes`, terminal use asks separately about bed clearance and Start, showing the
current state each time. `clear mini` is an informational status command. Pause and resume
also show a fresh challenge summary before confirmation or accept `--yes`.
See [Stop: read this first](#stop-read-this-first) for the shared Stop, Cancel, Pause
and Resume four-second limit, supported backends and refusal behavior.

The plain-text `printers` listing shows “Bed check needed” with the reason and next
step, or a reminder to check and acknowledge the bed when no reason is available.
Printer JSON includes optional `needs_clearing`, `needs_clearing_reason`, and `detail`.
After Stop, Cancel of a started job, or a service restart, the reason explains why
a fresh bed check is required, even with a bed sensor. Check the bed, then confirm
it is clear; the reason is then cleared. Start refusals include the same explanation; see [the API](print-api.md).
If Start was already attempted or its reply was lost, check printer status to see
whether the job started; do not repeat Start. A changed prepared file needs a new
preparation and review.

See [Controls and bed clearance](print-api.md#controls) for polling, expiry,
not-sent refusals, and PrusaLink `READY` rules.

Standalone CLI commands save tracked jobs and reviews separately from service jobs. Use
the service API to control service jobs. The attempted Start is saved before sending it,
so restarting cannot silently retry it. The service persists tracked jobs and reconciles
live identity before control after a restart.

## OctoPrint

Controls: `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.

Configure the host explicitly; Dutchman performs no discovery. HTTP and HTTPS are accepted,
including a reverse proxy base path. HTTPS verifies the hostname and certificate against system
trust; there are no certificate exceptions. Redirects are refused. Keep HTTP on a trusted local
network. Only text G-code is sent, using your separately installed PrusaSlicer or OrcaSlicer.

```toml
[backend]
kind = "printers"

[slicers.local]
kind = "prusaslicer" # or "orcaslicer"
# path = "/path/to/prusa-slicer"

[[printers]]
kind = "octoprint"
id = "workbench"
name = "Workbench printer"
model = "Your commissioned printer model"
url = "https://octoprint.example/printing"
api_key = "REPLACE_WITH_YOUR_OCTOPRINT_USER_OR_APPLICATION_KEY"
slicer = "local"
printer_profile = "Your installed printer preset"
print_profile = "Your installed print preset"
filament_profile = "Your installed filament preset"
```

Create a key in your local OctoPrint installation. Prefer a user-approved application key
from [Application Keys](https://docs.octoprint.org/en/main/bundledplugins/appkeys.html), or
generate a personal key in your user settings using the API key controls in the change-password
dialog, described in [API authentication](https://docs.octoprint.org/en/main/api/general.html#authorization).
The key needs status, version, printer-profile read, file-list, upload, delete, select, print, pause,
and cancel permissions. Permission failures are reported as authentication failures; inspect
the key's permissions in OctoPrint. Dutchman sends it only as `X-Api-Key`, never in a URL.
No cloud account or application registration is required. Keep the config private.

Commission all three slicer profiles for the actual model, build volume, nozzle, toolhead,
material, and plate. Per-job profile differences are refused. Only single-extruder profiles
are accepted; material-slot assignment is unsupported. Review the active OctoPrint printer
profile and serial connection too. OctoPrint's REST status cannot verify physical printer
identity, firmware, loaded material, or plate changes. Check these physically before every
confirmation; a changed physical setup requires new preparation and review.

Status reads the documented [connection](https://docs.octoprint.org/en/main/api/connection.html),
[printer](https://docs.octoprint.org/en/main/api/printer.html), and
[job](https://docs.octoprint.org/en/main/api/job.html) endpoints within four seconds. A reachable
host with disconnected serial reports offline. Opening, missing, contradictory, or unknown
states block control. Summary states prefer the documented flags over display text.
Starting, Resuming, Printing from SD, Pausing, Cancelling, and Finishing report printing;
Finishing remains [unresolved](#words-used-here) until newer history establishes the terminal result. Paused
reports paused. Error and Offline after error report error. Connection/detection phases and
SD/file transfers report busy with their phase in detail.
Starting still requires complete flags and consistent Operational readiness. Progress, remaining time,
temperatures, and selected file name are reported when available. Missing values stay absent.

Before starting, acknowledge the checked bed through a `clear` challenge and the confirmed
API clear route. Clearance belongs to the running server and expires under the shared
polling policy; a separate command line invocation cannot retain it. While clearance is held,
polling reads the recursive file list as well as status. A newer `prints.last.date` on any
file, or a job or state change seen by polling, withdraws clearance even if the printer is
idle again. Activity between polls with no retained history or identity change remains
unobservable. Clear and Start each require their own server-issued challenge and fresh
`Plugin-Confirmation` header.

The sliced `nozzle_diameter` setting in the G-code comments must match the selected
OctoPrint printer profile's `extruder.nozzleDiameter`, during preparation, challenge review,
and before upload. Missing or ambiguous diameters are refused; mismatches name both values.
There is no override. Check the physical nozzle too: the profile describes configuration,
not a sensor reading.

Before starting, Dutchman checks input and G-code bytes, configured profiles, the active
OctoPrint connection and printer profile, and server version against preparation. It checks
fresh readiness before upload and again before start. It stages a uniquely named local file
using [file operations](https://docs.octoprint.org/en/main/api/files.html), with select and print
disabled, refusing an existing name. Uploads are capped at 200 MiB with a 30-second transport
idle timeout, reset by byte progress. It requires a completed upload and validates the stored name,
origin, machine-code type, and size. Failed or [uncertain](#words-used-here) uploads, including failed stored-file
validation, trigger deletion of the staged remote file before the error is returned. If
deletion cannot be confirmed, inspect OctoPrint storage and remove it before preparing again.
These failures never send Start. It selects without printing, reads the selected file
back, and only then sends the explicit job start command once. A conflict or lost reply
requires status reconciliation; an attempted start is never repeated automatically.

Pause, explicit resume, and cancel require a fresh local file-name/origin match to the job
Dutchman started. Pause never toggles. OctoPrint supplies no execution ID, so external reuse
of the exact staged file cannot be distinguished; avoid controlling these files elsewhere.
After an accepted start or cancel, Dutchman polls for up to 25 seconds; pause and resume
poll for up to 10 seconds. It announces pending on stderr while waiting, then reports an
unconfirmed pending outcome if the deadline expires. Polling only reads status and never
repeats the command. Read status before another action after an uncertain result.
An idle machine alone does not prove completion. Dutchman requires a newer print-history
record for that file after observing it active. History dates are finite floating-point Unix
timestamps; fractions are retained when comparing against the pre-start history. A successful record means done; an unsuccessful
record means failed, or cancelled when this companion requested cancellation. Without that
evidence the outcome stays unresolved. After a start attempt, finish, cancellation, or failure, check and acknowledge the bed
again. An explicit not-sent refusal preserves an otherwise fresh acknowledgement. CLI state preserves attempted starts across
restarts; the service uses the same confirmation and safety policy described in
[the job API](print-api.md).

## Bambu Lab LAN control (experimental)

See [Filament slots](#filament-slots) for AMS and external-spool reports, advisory
matching, and a saved per-job `--slot-map` override of `ams_mapping`. It has not
been confirmed on a real printer yet.

Controls: none by default; `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`
with `lan_control = true`.

Bambu monitoring and local preparation with OrcaSlicer are available by default.
Control is **experimental, verified against simulated printers only**. Check it on your
own printer before relying on it. Set `lan_control = true` in that printer's config
only after confirming LAN/Developer Mode allows control. Upload, Start, pause, resume,
and cancel then use the same review and bed-clear checks as PrusaLink. Preparation
produces a sliced 3MF and estimates without contacting storage. No cloud account is used.

Enable LAN mode using Bambu's [LAN setup instructions](https://wiki.bambulab.com/en/knowledge-sharing/enable-lan-mode).
Find the LAN access code in the printer's LAN/network settings. Find the serial number on
the printer's identification label or its device information screen; enter the printer
serial, not its display name. Menus depend on model and firmware. Bambu's
[Developer Mode announcement](https://blog.bambulab.com/updates-and-third-party-integration-with-bambu-connect/)
explains that newer authorization firmware may require manually enabling Developer Mode
to expose MQTT. Availability depends on model and firmware. Monitoring permission does
not establish control permission.

```toml
[backend]
kind = "printers"

[slicers.prusa]
kind = "prusaslicer"
# path = "/path/to/prusa-slicer"

[slicers.orca]
kind = "orcaslicer"
# path = "/path/to/orca-slicer"
# datadir = "/path/to/OrcaSlicer"
timeout_seconds = 600

[[printers]]
kind = "prusalink"
slicer = "prusa"
id = "mini"
name = "Workbench MINI"
model = "Original Prusa MINI+"
url = "http://mini.local"
api_key = "REPLACE_WITH_PRUSALINK_API_KEY"
printer_profile = "Original Prusa MINI & MINI+"
print_profile = "0.20mm QUALITY @MINI"
filament_profile = "Generic PLA"

[[printers]]
kind = "bambu"
slicer = "orca"
id = "bambu"
name = "Workbench Bambu"
model = "Bambu Lab A1"
host = "printer.local"
# port = 8883 # Optional MQTT TLS port; defaults to 8883.
# ftps_port = 990 # Optional implicit FTPS port.
lan_control = false # Change only after confirming control permission.
serial = "REPLACE-WITH-PRINTER-SERIAL"
access_code = "REPLACE_WITH_LAN_ACCESS_CODE"
ca_file = "/path/to/trusted-bambu-ca.pem"
# Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits.
printer_profile = "Bambu Lab A1 0.4 nozzle"
print_profile = "0.20mm Standard @BBL A1"
filament_profile = "Generic PLA @BBL A1"
```

Use the exact preset names installed in each slicer. This single config prepares both
the MINI through PrusaSlicer and the A1 through OrcaSlicer. Keep the config private (`chmod 600`
on Unix). The access code never appears in reports or connection diagnostics.

Connections use MQTT over TLS. The optional `port` defaults to 8883 and must be between
1 and 65535. Set exactly one trust option: a PEM CA file
obtained through a trusted distribution, or `cert_sha256`, the SHA-256 fingerprint of the
printer's DER certificate, obtained and checked independently. Fingerprints contain 64
hexadecimal digits without colons. CA validation checks the configured serial as the
certificate name, even when connecting by IP. Address-based SNI is suppressed. Pinning
checks the exact certificate and its TLS handshake signature. A replacement certificate
requires an explicit new trust decision. Monitoring always verifies configured trust.
No vendor CA is bundled: this avoids assuming permission to redistribute a CA from community sources.

To set up a printer in one go, use `init --read-certificate`
([how it works](#read-a-bambu-certificate-during-init)). To read the certificate of a printer
already in the config before enrolling its pin, run
`dutchman-print --config config.toml fingerprint bambu [--json]` (omit the brackets).
It connects once to that printer's configured TLS port, sends no MQTT login or access
code, and prints SHA-256, subject, issuer, and validity dates. Compare the fingerprint
with what the printer shows, if anything, and check it independently before pasting it
as `cert_sha256`. This observation alone does not establish trust. The command never
writes config. It permits missing trust for the selected printer so initial enrollment
is possible; normal monitoring still requires exactly one trust option. JSON fields are
`cert_sha256`, `subject`, `issuer`, `not_before`, `not_after`, and `instruction`.

The service keeps one connection per configured printer once status is first requested.
Standalone commands disconnect when they finish; control-enabled commands keep monitoring
during review and execution. Reports merge changed fields, preserve
missing estimates, convert remaining minutes to seconds, and retain the original state in
`detail`. IDLE, FINISH and FAILED map to idle when no active serious fault is present;
PREPARE/RUNNING map to printing and PAUSE to paused. Unknown states map to error.
FINISH/FAILED retain the completed execution's identity and require a new bed check.
Their existing `print_error` is historical; an error appearing or changing after the
terminal transition is active and blocks readiness. Idle never establishes success.

Up to 64 active HMS entries are retained. Severity comes from bits 8–11 of `attr`:
1 (fatal) and 2 (serious) block Start; 3 (common) and 4 (info) do not. Unknown severity
or malformed/oversized HMS data blocks Start. Active codes and their Bambu HMS wiki
links appear in `detail`. Any HMS alert accompanying PAUSE reports `attention`, adds “Needs attention”
and prevents Resume. Stop remains available for the matching live execution.

Freshness requires an established MQTT connection and an incoming message within
30 seconds. Changed fields merge onto the cached state, including across reconnects (readiness
for Start must be reported again after one);
unchanged machine state and error fields need not repeat. A disconnected connection
is offline. Reconnects back off from one to 60 seconds. Complete-report requests are
spaced at least five minutes apart to protect P1 printers, while incoming deltas are
processed throughout that wait. Only a live connection with recent traffic restores
availability. P1/A1 delta and reconnect pacing behaviour still needs a hardware check.
No discovery or cloud login is implemented.

Start stages the reviewed bytes over implicit FTPS (`ftps_port`, default 990). Both
connections use the configured certificate trust. The passive data connection must
resume the control TLS session before file bytes are sent; completion requires a
matching server-reported file size. Start checks fresh idle status and no active fault
before upload and again before sending `project_file` once. FINISH/FAILED permit Start
after a separate bed acknowledgement through the running server. The attempt is saved before
sending, so a lost reply or restart cannot cause an automatic second Start. Read job
status to reconcile an [uncertain](#words-used-here) outcome. A reply reporting rejection names authorization
as a possible cause; delivery or an acknowledgement alone never means execution.
Commands wait for matching live state for up to 25 seconds for start/stop and 10 seconds
for pause/resume. Pending is announced on stderr before “not confirmed”; waiting never
resends a command. Failed or uncertain FTPS uploads delete the staged file before returning
an error. If cleanup is not confirmed, inspect storage and remove it before preparing again.
Pause and resume require the start time reported on the current MQTT
connection after a reconnect. Cached execution fields remain available for Stop
while waiting for those reports. Pause, resume, and job cancel require a matching tracked execution. Printer Stop also
applies to an external live execution after a fresh identity-bound confirmation.
Matching requires both the unique subtask name and a positive `gcode_start_time`; missing
execution identity blocks control. A later execution of the same file is a different job.
FINISH and FAILED consume bed clearance even between status polls. Stop requires FAILED
for the matching job before reporting cancellation; idle alone proves no outcome.

Bambu commands use the existing monitoring MQTT connection and match replies by sequence
number. Stop and Cancel have a separate bounded queue that waits for space instead of
refusing a full queue. They take priority over telemetry events and other queued commands,
and interrupt reconnect backoff while retaining fresh telemetry and execution identity
checks. They use no additional MQTT connection. Reconnect never replays a sent command. Upload is refused when telemetry reports no SD
card. Preparation and printing status show the current stage in `detail`; unknown stage
codes remain visible as numbers. Dual-extruder reports without `nozzle_temper` use extruder
0 (or 1 when 0 is absent) for the scalar temperature and list both available readings in
`detail`. Bed leveling stays enabled unless `bed_leveling = false` is explicitly set in
that printer's `start_profile` table. These details use
[Bambu's temperature field documentation](https://portal.bblmw.com/fleet-hub/wb76oog4i8k/files/Bambu%20Fleet%20Hub%20HTTP%20API%20EN%20v1.0.0.pdf),
[community MQTT field notes](https://github.com/Doridian/OpenBambuAPI/blob/main/mqtt.md)
and [community activity code notes](https://github.com/Doridian/OpenBambuAPI/blob/main/gcode.md#m1002).


The single start profile is `lan-project-1`, a local plate-1 project profile. It uses
`Metadata/plate_1.gcode`, local identifiers of zero, automatic bed type, and no timelapse.
Bed leveling defaults on; the other calibration options default off. It requires `Metadata/project_settings.config` with
an explicit `filament_type` array. Missing metadata or tool selections outside that list
are refused. Prepare and review again after changing any start setting.

Before upload, the sliced plate G-code comments or project settings must provide one
unambiguous `nozzle_diameter` matching the installed report. A slicer-written
`nozzle_type`, when present, must match the installed nozzle material. Each mapped
`filament_type` must match its AMS slot's `tray_type`; a single filament without AMS
mapping must match external-spool `vt_tray.tray_type`. Missing live values or mismatches
refuse upload and name the required and installed values. Fit/load matching hardware
and material or prepare again; there is no mismatch override.

Optional settings belong to the Bambu printer table (place these after its profile names):

```toml
# Map every project filament, numbered from 1, to a zero-based global AMS slot.
# ams_mapping = { "1" = 3, "2" = 0 }
[printers.start_profile]
name = "lan-project-1"
archive_url = "sdcard"          # Alternative: "ftp"
md5_target = "plate"            # Alternative: "empty"
leveling_field = "bed_leveling" # Alternative: "bed_levelling"
ams_convention = "per-filament" # Alternative: "right-aligned-five"
bed_leveling = true # Set false explicitly to disable bed leveling.
flow_cali = false
vibration_cali = false
layer_inspect = false
```

`sdcard` sends a `file:///sdcard/` archive URL; `ftp` sends `ftp:///`. `plate` hashes the
plate G-code with MD5; `empty` sends an empty MD5 string. No archive-hash target is
established by the cited documentation. The spelling setting chooses exactly one bed
leveling field. `per-filament` sends one slot per filament, in project order, with global
slots 0–15. `right-aligned-five` puts the same ordered assignments at the end of a
five-element array, pads with -1, and supports at most four filaments and slots 0–3.
Every filament in a multi-filament archive needs an explicit mapping; refusal lists each
missing filament number and material. A single filament with no mapping uses the
community-documented `use_ams = false` and empty-string mapping form for external spool.
This does not load filament: check the spool and physical tooling before review.

Defaults follow the more recent [first-hand project notes](https://github.com/voska/bambu/blob/main/docs/protocol.md)
for the URL, plate checksum, spelling, and per-filament mapping. The alternatives follow
[OpenBambuAPI's project and AMS documentation](https://github.com/Doridian/OpenBambuAPI/blob/main/mqtt.md).
These sources disagree and provide no universal firmware contract. Select alternatives
only after checking your model and firmware; the profile name is a version identifier,
not a hardware certification. Unsupported values are refused before a command is sent.

## Moonraker (Klipper)

Controls: `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.
`resume` is omitted unless `resume_commissioned = true`.

Configure the Moonraker address explicitly; there is no discovery. HTTP and HTTPS are
supported, including reverse-proxy base paths. HTTPS uses system certificate trust and
checks the configured hostname; redirects and certificate exceptions are refused.

```toml
[backend]
kind = "printers"

[slicer]
kind = "prusaslicer" # or "orcaslicer"; use named slicers for multiple choices
# path = "/path/to/prusa-slicer"

[[printers]]
kind = "moonraker"
id = "klipper"
name = "Workbench Klipper"
model = "Commissioned Klipper printer"
url = "http://printer.local:7125"
api_key = "REPLACE_WITH_YOUR_MOONRAKER_KEY"
printer_profile = "Commissioned machine"
print_profile = "Reviewed print settings"
filament_profile = "Loaded material"
resume_commissioned = false
```

Obtain the API key through the installed interface's authorization controls. It is sent
as `X-Api-Key`. Omit `api_key` only when the installation explicitly trusts this client.
Other authentication forms are not implemented. No cloud account is required. See
[Moonraker authorization](https://moonraker.readthedocs.io/en/latest/external_api/authorization/).

Status opens one monitoring WebSocket lazily at `/websocket` (WSS for HTTPS), using
that same API key header and reverse-proxy base path. It subscribes only to available
objects, uses the subscription reply as a baseline, and merges changed object fields.
A live connection and a message within 30 seconds are required to reuse that baseline.
Before the first baseline, after socket loss, and while reconnecting, each status read
falls back to the existing HTTP status query. Reconnects use exponential backoff from
one to 30 seconds and never replay commands. Klippy disconnect or shutdown notifications
invalidate readiness until a new subscription baseline arrives. Graceful shutdown closes
the socket. Messages and merged object state are each limited to 1 MiB.
Uploads, machine commands, file metadata, and execution history continue to use HTTP;
execution identity, confirmation, readiness, and bed-clear checks still apply.

Commission profiles for the actual model, build volume, nozzle, tooling, material, and
plate. Only a single extruder is supported for control; [unresolved](#words-used-here) material slots are
refused. [Snapmaker U1](#snapmaker-u1) printers have their own tool rule. Loaded material and physical plate identity have no universal telemetry here:
check them before confirming each start. Set `resume_commissioned = true` only after
checking that this printer's installed pause/resume macros behave safely. A changed
machine configuration, including macros, requires fresh preparation and review.

The HTTP fallback reads server connectivity, available objects, and a full object
snapshot. The same mapping applies to subscription baselines and merged updates.
Klippy startup reports busy while it connects; shutdown, error, missing objects,
and contradictory states block movement; disconnection or unavailable telemetry reports offline. `print_stats` standby,
complete, and cancelled map to idle; printing and paused retain those states; unknown
states map to error. `detail` contains the known state or a safe explanation. Raw fault
messages are omitted because they may contain private data. Progress is a fraction;
temperatures and job names remain absent when unavailable. Live `seconds_left` is omitted
because these objects provide no universal time-left measurement. Preparation estimates
still come from the slicer. See [printer objects](https://moonraker.readthedocs.io/en/latest/printer_objects/).

Preparation slices locally to text G-code and reads machine configuration without uploading.
The slicer-written `nozzle_diameter` must match Klipper's
`configfile.settings.extruder.nozzle_diameter` during preparation, challenge review, and
before upload. Missing or ambiguous values block the action; mismatches name both diameters.
There is no override. This verifies configuration; check the physical nozzle separately.
See [Klipper configuration status](https://www.klipper3d.org/Status_Reference.html#configfile).

Acknowledge the bed through a clear challenge and the API clear route in the running server,
then request a separate Start challenge. Clearance expires and is polled under the shared policy.
Polling also reads the latest Moonraker history entry: changes to execution identity or its
fractional start timestamp, or to observed `print_stats` state or filename, withdraw clearance.
History timestamps remain finite floating-point Unix seconds, without truncation.
Activity with no retained history or observed state change cannot be detected.

Start requires fresh ready status, an acknowledged clear bed, unchanged input and G-code,
and unchanged machine identity, firmware, configuration, and profiles. A unique file is
staged under `gcodes` with `print=false` and a SHA256 checksum; existing staging names are
refused. The upload must report neither printing nor queueing. Stored metadata must match
the reviewed filename and size before an explicit print start. Prepared files are limited
to 200 MiB, response bodies to 1 MiB, status snapshots to four seconds, and upload inactivity to
30 seconds, reset by transport byte progress. Metadata that is not ready within these checks
blocks start; it does not cause a start retry. Failed or [uncertain](#words-used-here) uploads and failed
stored-file validation trigger deletion of the staged file before returning an error.
If cleanup cannot be confirmed, inspect Moonraker storage and remove the file before preparing again.
These failures never send Start. See [file management](https://moonraker.readthedocs.io/en/latest/external_api/file_manager/).

Every start, pause, resume, cancel, and clear uses the shared CLI/API confirmation and bed
policy. Tracked service and CLI jobs are checkpointed after changes; a start attempt is saved
durably before sending the command.
A lost reply is reconciled through fresh status, file metadata, and job history; start is
never repeated automatically. Accepted commands poll for matching status for up to 25 seconds
for start/cancel and 10 seconds for pause/resume, announcing pending on stderr.
Expiry leaves an unconfirmed outcome: read status before another action. Polling never resends
the command. Pause, resume, and cancel require the same live filename and
execution ID started here. Moonraker's history component must be available for execution
tracking and control. Completion, cancellation, and failure remain separate outcomes;
idle alone cannot finish a tracked job. A start attempt consumes bed clearance unless the backend explicitly reports that
nothing was sent and the acknowledgement is still fresh. Terminal reports require a new check. A stop requested during upload or pending start
cancels that same job once fresh status identifies it. See [print control](https://moonraker.readthedocs.io/en/latest/external_api/printer/)
and [job history](https://moonraker.readthedocs.io/en/latest/external_api/history/).

Testing uses synthetic responses on test-owned loopback servers. Physical printer and
macro commissioning remains an installation step.

## Snapmaker U1

Controls: `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.
`resume` is omitted unless `resume_commissioned = true`.

The Snapmaker U1 runs Snapmaker's fork of Moonraker. Its published
[API documentation](https://github.com/Snapmaker/u1-moonraker/blob/main/docs/web_api.md) is
upstream Moonraker's, so `kind = "snapmaker-u1"` uses the Moonraker backend above: the same
address and `api_key` settings, status mapping, staging, start, pause, resume, cancel, Stop,
history reconciliation, confirmations, bed clearance, and cleanup. Only the toolhead checks
differ. A pending status poll does not hold up Stop while waiting for metadata or history.
Stop uses a separate connection, still checks the live execution, and limits status
reads to four seconds. This also applies to other Moonraker printers.

```toml
[[printers]]
kind = "snapmaker-u1"
id = "u1"
name = "Workbench U1"
model = "Snapmaker U1"
url = "http://u1.local:7125"
api_key = "REPLACE_WITH_YOUR_MOONRAKER_KEY"
printer_profile = "Commissioned U1 profile"
print_profile = "Reviewed print settings"
filament_profile = "Material loaded in the print tool"
resume_commissioned = false
```

The printer's tools are Klipper's `extruder`, `extruder1`, and so on in
`configfile.settings`, numbered from 0 without gaps, each with a `nozzle_diameter`. Another
section named `extruder...`, a missing nozzle size, or an active `toolhead.extruder` that
is not one of these tools is refused. Status `nozzle_temperature` is the active tool's.

The documented API reports no loaded material per tool, so a job may use only one tool.
The sliced G-code must select it with a `T<n>` command, where `T0` is `extruder` and `T1` is
`extruder1`. Preparation, challenge review, and the check before upload refuse G-code that
selects no tool, selects more than one (naming them), selects a tool the printer does not
have, or changes tools with `ACTIVATE_EXTRUDER`. The slicer's `nozzle_diameter` entry for
that tool must match that tool's configured `nozzle_diameter`; a mismatch names the tool and
both diameters, and missing or disagreeing values are refused. There is no override. A
changed tool count or nozzle size after preparation requires preparing again.

Check the material loaded in the print tool, the physical nozzle, and the plate before
confirming each start. Testing uses a simulated U1 on a test-owned loopback server.

## Duet (RepRapFirmware standalone)

Controls: `start`, `pause`, `resume`, `cancel`, `stop`, and `clear`.

This backend uses the standalone RepRapFirmware HTTP interface (`rr_` requests) of a Duet
board running without a single-board computer. For an attached SBC running Duet Software
Framework, use the [SBC variant](#duet-with-sbc-duet-software-framework). Configure the
address explicitly; [`find --identify`](#find-printers-on-your-network) can look it up. HTTP is the board's own interface; HTTPS is accepted only through a gateway you configure, which must
present a certificate trusted by the system, for the configured hostname. Redirects and
certificate exceptions are refused. Keep HTTP on a trusted local network.

```toml
[backend]
kind = "printers"

[slicer]
kind = "prusaslicer" # or "orcaslicer"; use named slicers for multiple choices

[[printers]]
kind = "duet"
id = "duet"
name = "Workbench Duet"
model = "Commissioned Duet printer"
url = "http://duet.local"
password = "REPLACE_WITH_THE_MACHINE_PASSWORD" # omit when none is set
nozzle_diameter = 0.4 # millimetres; the installed nozzle
printer_profile = "Commissioned machine"
print_profile = "Reviewed print settings"
filament_profile = "Loaded material"
```

`password` is the machine password set with `M551`. Omitting it sends none; the firmware
then assumes its default. It is sent only to the login request and never appears in
reports, logs, or errors. Each login requests a session key (RepRapFirmware 3.5 and later)
and sends it as `X-Session-Key`. Older firmware associates the session with this computer's
address instead, so other clients on the same computer share it. The reported session
timeout is honoured: an idle session logs in again first. A request refused with 401 logs
in again; reads and uploads are then sent once more, but G-code is never resent: the
command reports that the session expired and needs fresh status before another action.
A refused password reports an authentication failure; a board with no free sessions
reports that in `detail` as an offline state. Close other clients or wait for their
sessions to expire. See [HTTP requests](https://github.com/Duet3D/RepRapFirmware/wiki/HTTP-requests).

The object model does not report a nozzle diameter. Set `nozzle_diameter` to the installed
nozzle after checking it, in millimetres, greater than 0 and at most 10. Duet, Repetier-Server, and PrusaLink printers accept it; PrusaLink uses it only when
the printer omits its nozzle diameter. Preparation, challenge review, and upload refuse a missing value, and the sliced
`nozzle_diameter` must match it; mismatches name both values, with no override. This checks
configuration, not the physical nozzle. Commission the profiles for the actual model, build
volume, tooling, material, and plate. Only one tool with one extruder and one heater is
supported for preparation and control.

Status reads the [object model](https://github.com/Duet3D/RepRapFirmware/wiki/Object-Model-Documentation)
with `rr_model` keys `state`, `job`, `heat`, and `tools`, within four seconds. The legacy
`rr_status` response is not used. `state.status` maps as follows; `detail` keeps the known
value:

| `state.status` | State |
|---|---|
| `idle` | idle |
| `processing`, `pausing`, `resuming`, `cancelling`, `changingTool` | printing |
| `paused` | paused |
| `busy`, `starting`, `updating`, `simulating` | busy |
| `halted` | error |
| `off`, `disconnected` | offline |
| anything else | error, with an unknown-state `detail` |

Only idle permits Start. `job_id` is the live file path, such as
`0:/gcodes/part.gcode`, and `job_name` its file name. Progress is
`job.filePosition / job.file.size`: the fraction of file bytes read, not of elapsed print
time. `seconds_left` comes from `job.timesLeft.file` when the firmware reports it. The
nozzle temperature is the first heater of the tool numbered `state.currentTool`, found by
tool number rather than list position; it is omitted when no tool is selected. The bed
temperature uses the first configured entry of `heat.bedHeaters`.

Preparation slices locally to text G-code and reads board name, firmware version, machine
name, axis limits, and tool configuration without uploading. Changes to any of them, or to
the input, G-code, or profiles, require new preparation and review. Acknowledge the bed
through a clear challenge and the API clear route in the running server, then request a
separate Start challenge. Clearance follows the shared policy; polling also withdraws it
when the status, the live file, or `job.lastFileName` changes. Activity between polls that
leaves all three unchanged cannot be detected.

Start checks fresh idle status and the review, then lists `0:/gcodes` with `rr_filelist`
and refuses an existing staging name. It uploads the unique file with `POST /rr_upload`,
raw bytes, `Content-Length`, and a CRC-32, under the shared 30-second transport idle
timeout. The reply must report `err` 0 and the listing must show the reviewed size. Failed
or [uncertain](#words-used-here) uploads and failed size checks delete the staged file with `rr_delete` and
confirm through the listing that it is gone before returning an error; Start is never sent.
If cleanup cannot be confirmed, inspect Duet storage and remove the file before preparing
again. After a final idle and review check, the attempt is saved durably and
`M32 "0:/gcodes/<file>"` is sent once through `rr_gcode`. A lost reply is reconciled from
status and never causes a second Start. See the [G-code reference](https://docs.duet3d.com/User_manual/Reference/Gcodes).

Pause sends `M25` and resume `M24`, only for the live file this companion started. Cancel
and printer Stop use `M0`, which cancels only a paused job: a running job is first paused
with `M25`, so the machine's `pause.g` runs before `cancel.g` (or `stop.g`). Each command is
sent once. Start and cancel wait up to 25 seconds for matching status, and pause and resume up
to 10 seconds. `M0` must go out within four seconds of confirming Stop or Cancel, so the wait
for that pause ends there; if the pause is not confirmed, `M0` is [not sent](#words-used-here),
and the pause may still take effect. Pending is announced on stderr; expiry leaves an unconfirmed
outcome to reconcile from fresh status.

Standalone firmware does not report whether a file completed or was cancelled. A tracked
job becomes `cancelled` when this companion cancelled it and the printer is idle again,
`failed` when the printer halts, and otherwise `ended` (outcome unknown) once the printer
is idle after the job was seen running, or reports the job's unique file as the last one
processed. Status reads retain its staged file. Explicit Cancel, Stop, or forgetting the job may
remove it once fresh status shows it is no longer live; external files are never removed.

Testing uses synthetic responses on test-owned loopback servers. Session handling, path
spelling in `job.file.fileName`, delete replies for missing files, and macro behaviour still
need checking on a real board before relying on control.

### Duet with SBC (Duet Software Framework)

Use the configuration above with `kind = "duet-sbc"` and `url` pointing to DuetWebServer
on the SBC. Base paths are preserved. The same slicers, profiles, single-tool restriction,
`nozzle_diameter`, confirmations, bed clearance, status mapping, waits, Stop, and cleanup
rules apply. This variant has simulated coverage only; see the
[SBC hardware checks](hardware-checklist.md#duet-with-sbc-duet-software-framework).

The [DSF REST documentation](https://github.com/Duet3D/DuetSoftwareFramework/wiki/REST-API)
defines these transport differences:

- Login uses `GET /machine/connect`, with optional `password` in the query. The returned
  `sessionKey` is sent as `X-Session-Key`. After eight idle seconds, login is renewed.
  A 403 renews authentication for a read or refused upload once; G-code is never resent.
  A wrong password is an authentication failure. Disconnect uses
  `GET /machine/disconnect` on release when the runtime remains available; otherwise
  authentication expires on the server.
- `GET /machine/model` returns the full shared object model. Each status or machine
  review uses one bounded full-model read, with the same fields as standalone Duet.
- `GET /machine/directory/0:/gcodes` checks for an existing staging name. Upload sends raw
  bytes with `PUT /machine/file/0:/gcodes/<file>` and requires HTTP 201. DSF documents no
  CRC-32 upload parameter. Both the directory size and
  `GET /machine/fileinfo/0:/gcodes/<file>` size must match the reviewed bytes.
- Cleanup uses `DELETE /machine/file/0:/gcodes/<file>` (204, or 404 if already absent),
  followed by a directory read confirming absence. Failed or [uncertain](#words-used-here) uploads follow
  the same cleanup rule and never send Start.
- G-code uses `POST /machine/code?async=true` with a `text/plain` body. A 200 with an empty reply
  proceeds to the shared telemetry wait. Nonempty replies are treated conservatively as
  uncertain and are never shown or retried. Start is `M32`, pause `M25`, resume `M24`,
  and cancel or Stop `M0` after a confirmed pause.

The shared tracking policy reports `ended` for an ending without a confirmed companion
cancellation or halt; idle alone never establishes successful completion. Physical nozzle,
material, plate, and macro behaviour still require checks on the actual machine.

## Repetier-Server

Controls: `start`, `cancel`, and `clear`. Printer-level Stop, pause, and resume are refused.

`kind = "repetier"` talks to a [Repetier-Server](https://www.repetier-server.com/) installation,
a host program that runs one or more printers. Repetier-Server 2.0 is the final release: the
vendor has [ended development](https://www.repetier-server.com/the-end-of-repetier-server-development/),
made 2.0 free, and publishes no further fixes or compatibility updates. Configure the server
address explicitly; there is no discovery. HTTP and HTTPS are accepted, including a reverse
proxy base path. HTTPS uses system certificate trust and checks the configured hostname;
redirects and certificate exceptions are refused. Keep HTTP on a trusted local network.

```toml
[backend]
kind = "printers"

[slicer]
kind = "prusaslicer" # or "orcaslicer"; use named slicers for multiple choices

[[printers]]
kind = "repetier"
id = "bench"
name = "Workbench printer"
model = "Commissioned printer"
url = "http://repetier.local:3344"
api_key = "REPLACE_WITH_THE_REPETIER_SERVER_API_KEY"
slug = "Workbench" # the printer's slug in Repetier-Server
nozzle_diameter = 0.4 # millimetres; the installed nozzle
printer_profile = "Commissioned machine"
print_profile = "Reviewed print settings"
filament_profile = "Loaded material"
```

The server listens on port 3344 unless its configuration changes that. One server can host
several printers, so `slug` names the one this entry controls: 1–64 letters, digits, hyphens,
or underscores, as shown in Repetier-Server's printer settings. Only Repetier-Server printers
accept `slug`. Use a user's API key from **User Profiles** to give Print only that user's
rights, or the global key in **Global Settings → Connectivity**. The key is sent only as the
`x-api-key` header, never in a URL, because the manual warns that proxies may store keys
given as the `apikey` parameter. It never appears in reports, logs, or errors. Print needs
the printing, adding files, and deleting files permissions.

Every request uses the manual's [API](https://www.repetier-server.com/manuals/programming/API/index.html):
websocket commands are sent through its REST form, `/printer/api/<slug>?a=<command>&data=<json>`,
and uploads go to `/printer/model/<slug>`. No websocket is opened, so no session or ping is
needed and server events are not received.

### Status

Status reads `listPrinter`, `stateList`, and `listJobs` within four seconds. The entry whose
`slug` matches maps as follows; `detail` keeps the value shown:

| `listPrinter` entry | State | `detail` |
|---|---|---|
| `online` 0, `active` false | offline | `deactivated` |
| `online` 0 | offline | `offline` |
| `online` 1, `active` true, `job` `none` | idle | `online, no job` |
| `online` 1, `active` true, `job` naming a job | printing | `online, job active` |
| anything else | error | the raw `online`, `active`, and `job` values |
| no entry with the slug | error | asks you to check `slug` |

The manual shows only `none` for `job` and lists no state values, so nothing else is
inferred. Repetier-Server reports no paused state over this interface: a paused job still
shows as printing. Only idle permits Start. `job_name` is the live `job` value, and `job_id`
is the id of the queued job with that name in `listJobs`, when exactly one has it. The manual
does not give units for `printTime` or say what `printedTimeComp` measures, so `progress` and
`seconds_left` are omitted. The nozzle temperature is `tempRead` of the extruder numbered
`activeExtruder` in `stateList`, and the bed temperature `heatedBed.tempRead`. Target
temperatures (`tempSet`) are not reported, since the job API has no field for them. An
authentication error reply reports offline with an authentication `detail`.

### Preparation and Start

Repetier-Server does not report a nozzle diameter. Set `nozzle_diameter` to the installed
nozzle after checking it, in millimetres, greater than 0 and at most 10. Preparation,
challenge review, and upload refuse a missing value, and the sliced `nozzle_diameter` must
match it; mismatches name both values, with no override. Preparation slices locally to text
G-code and reads the server `version` and the printer's `getPrinterConfig`: firmware name,
printer name and variant, heated bed, axis limits, and extruders. Only a printer configured
with one extruder is supported. Changes to these, or to the input, G-code, or profiles,
require new preparation and review. Acknowledge the bed through a clear challenge and the API
clear route in the running server, then request a separate Start challenge. Clearance follows
the shared policy; polling also withdraws it when the state, the live job name, or its id
changes. Activity between polls that leaves all three unchanged cannot be detected.

Start checks fresh idle status and the review, refuses a staging name already present in
`listModels` or `listJobs`, and asks `canUploadGCodeWithSize` for free space. It uploads the
reviewed G-code as multipart field `filename` to `/printer/model/<slug>?a=upload&name=<name>`,
where the name is unique to the job, under the shared 30-second transport idle timeout. The
manual does not describe the upload reply, so success is HTTP 200 without an `error`, and
`listModels` must then list exactly one model with that name and the reviewed size as
`length`. A failed or [uncertain](#words-used-here) upload or a failed check removes the staged model with
`removeModel` and confirms through `listModels` that it is gone before returning an error;
nothing is queued or started. If cleanup cannot be confirmed, inspect the model list and
remove the model before preparing again.

`copyModel` takes a flag to start the print, so the attempt is saved durably before it is
sent, once, with `autostart` false. The queued job is found in `listJobs` by its unique
name; if it cannot be found, the outcome is reported as unconfirmed and nothing more is
sent. If the printer is still idle, `startJob` is sent once with the queued job's id. A lost
reply is reconciled from status and never causes a second Start. Start waits up to 25
seconds for the printer to report the job; pending is announced on stderr, and expiry leaves
an unconfirmed outcome to reconcile from fresh status. A server that starts the queued job
by itself is waited for and never sent `startJob`.

### Cancel, Stop, pause, and resume

Cancel sends `stopJob` once, only while the live `job` is the unique name of
the job this companion started, and waits up to 25 seconds for the printer to stop reporting
it. `stopJob` takes no job id and stops whatever runs on the printer, so printer-level Stop
is refused; use Cancel for tracked jobs and stop external work in Repetier-Server. The live
name is checked just before the command, but a job the server starts in the moment between that check and `stopJob` would be
stopped instead; keep the server's automatic start of the next queued job off for printers
used with Print. A job that was queued but never ran, for example after a refused `startJob`,
is cancelled with `removeJob`, which the manual allows only for a job that is not printing,
and confirmed through `listJobs`.

The manual documents no pause command, and Repetier-Server reports no paused state, so
pause is refused and resume is never offered: a paused job could not be told apart from a
running one. Pause and resume jobs in Repetier-Server; `continueJob` is [not sent](#words-used-here).

Repetier-Server reports how a job ended only through websocket events, which Print does not
receive. A tracked job becomes `cancelled` when this companion stopped it and `ended`
(outcome unknown) when it no longer runs after being seen running. Status reads retain its staged model and any queued copy. Explicit Cancel, Stop, or
forgetting the job may remove them with `removeModel` and `removeJob` once fresh status
shows they are no longer live. Removal is confirmed through the lists; external files
are never removed.

### What needs a real server

Testing uses a simulated server on a test-owned loopback socket. Before relying on control,
check on a real Repetier-Server 2.0:

- the REST form's reply for each command, especially whether it is the websocket `data`
  payload unwrapped, and the reply to an upload;
- what `listPrinter` `job` holds while a job runs or is paused, and whether it is the name
  given at upload, with or without the `.gcode` extension (both are matched);
- whether `listModels` `length` is the stored size in bytes;
- whether `copyModel` with `autostart` false ever starts a job, on 2.0 and on servers older
  than 0.93, which do not document the flag;
- whether a queued job stays in `listJobs` while printing and after it ends;
- whether `stopJob` also stops a paused job, and how `removeJob` replies for a printing job.

## Elegoo (SDCP)

Controls: `stop` only for resin; none for Centauri. Bed clearance is unavailable for both.
Print can monitor Elegoo resin printers and send Stop. Pause, Resume, Start and Cancel
are refused with `"sent": false`, before contacting the printer. Send resin jobs from
a resin slicer or the printer; use the printer to pause or resume.

`kind = "elegoo-sdcp"` monitors Elegoo printers that speak SDCP, a JSON protocol over a
WebSocket. Set `profile` to say which protocol variant the printer uses; there is no default
and no detection:

- `profile = "resin"` follows CBD's
  [SDCP V3.0.0 specification](https://github.com/cbd-tech/SDCP-Smart-Device-Control-Protocol-V3.0.0)
  for resin printers. It adds printer-level Stop.
- `profile = "centauri"` is the Elegoo Centauri Carbon (FDM), from
  [community protocol notes](https://github.com/WalkerFrederick/sdcp-centauri-carbon/blob/main/README.md)
  written against firmware 1.1.29. It is monitoring only.

The two profiles share the connection and message envelope but never their status codes:
the same number means different things on each.

```toml
[backend]
kind = "printers"

[[printers]]
kind = "elegoo-sdcp"
profile = "resin"
id = "resin"
name = "Resin bench"
model = "Elegoo resin printer"
host = "192.168.1.40"
# port = 3030 # Optional; resin defaults to 3030.
# mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard.

[[printers]]
kind = "elegoo-sdcp"
profile = "centauri"
id = "centauri"
name = "Centauri Carbon"
model = "Elegoo Centauri Carbon"
host = "192.168.1.41"
```

`host` is the printer's hostname or IP address, without a scheme or path. Print connects to
`ws://<host>:3030/websocket` for resin and `ws://<host>/websocket` for Centauri; `port`
replaces either port. There is no UDP discovery or network scan: configure the address
yourself. Neither source describes a login, credentials, or TLS, so the connection is plain
and unauthenticated; keep these printers on a trusted local network. `mainboard_id`, at most
64 letters and digits, pins the printer's `MainboardID`; reports from another mainboard are
then refused and the printer shows offline. Print never slices for these printers, so they
take no `slicer` and no slicer profiles, and every other printer field is refused.

### Connection and freshness

Each printer keeps one WebSocket connection, opened at the first status read. Print requests
status with command 0 every 10 seconds and sends a text `ping` every 20 seconds; the Centauri
notes report that the printer closes a connection after about 60 seconds without client
traffic. A status report is fresh for 30 seconds. A connection that delivers nothing for 45
seconds is closed and reopened; reconnects back off from 1 second, doubling up to 30 seconds.
After any reconnect the printer reads offline, and refuses every action, until a new status
report arrives on the new connection; the reconnect also withdraws bed clearance. Messages
are limited to 1 MiB. Socket writes have a two-second deadline and command send
receipts a five-second one, so a stalled status poll or keepalive cannot hold Stop indefinitely. A stalled
write closes the existing connection; Print never opens a second concurrent connection or
resends a command. An unsent Stop queued behind that write can use the replacement
connection within its original receipt deadline, after fresh status confirms the same
mainboard, task and filename. While an unsent Stop is waiting, reconnects wait only 0.1 seconds instead of the usual backoff and request status at once; slow connection or status replies can still exhaust the original deadline. A Stop whose caller has given up is discarded.
A full command queue fails immediately. After an [uncertain](#words-used-here) send, read
fresh status before another action.

Requests use the specification's envelope (`Id`, `Data` with `Cmd`, `Data`, `RequestID`,
`MainboardID`, `TimeStamp`, and `From`). Resin requests add `Topic: sdcp/request/<MainboardID>`
and `From: 0`; Centauri requests match the notes' examples, with no `Topic` and `From: 1`.
`MainboardID` and `Id` are learned from the printer's reports and replies (or taken from
`mainboard_id`); until the first report, requests carry an empty `MainboardID`. Replies are
matched by `RequestID` and `MainboardID`; others are ignored.

### Resin status

`Status.CurrentStatus` lists machine activities and `Status.PrintInfo.Status` is the print
substate. The substate keeps its last value after a print ends, so it is read only in light of
the activity:

| Activity and substate | State | `detail` starts with |
|---|---|---|
| Printing (1), substate 1–5, 7 or 10 | printing | the substate: `HOMING`, `DESCENDING`, `EXPOSING`, `LIFTING`, `PAUSING`, `STOPPING`, `FILE_CHECKING` |
| Printing (1), substate 6 | paused | `PAUSED` |
| Printing (1), substate 0, 8 or 9 | printing | `PRINTING`: a retained STOPPED or COMPLETED never overrides an active print |
| File transfer (2), exposure test (3), self-test (4) | busy | `FILE_TRANSFERRING`, `EXPOSURE_TESTING`, `DEVICES_TESTING` |
| Idle (0), substate 0, 8 or 9 | idle | `IDLE`, `STOPPED`, `COMPLETED` |
| Idle (0) with an active substate | error | the substate, noting the contradiction |
| Nonzero `PrintInfo.ErrorNumber` | error | the substate, then `Error <n>:` and its meaning |
| Missing, empty, or unknown activity or substate | error | `UNKNOWN ACTIVITY` or `UNKNOWN PRINT STATUS <n>` |

`job_id` is `PrintInfo.TaskId` and `job_name` `PrintInfo.Filename`; both can remain from the
last job while idle. While printing or paused, `progress` is `CurrentLayer / TotalLayer` and
`seconds_left` is `(TotalTicks − CurrentTicks) / 1000`, since the specification gives ticks in
milliseconds. The UV LED (`TempOfUVLED`) and enclosure (`TempOfBox`) temperatures appear in
`detail`, rounded to whole degrees; they are never reported as nozzle or bed temperatures.

### Centauri status

Only `Status.PrintInfo.Status` is read, with the meanings the notes observed:

| `PrintInfo.Status` | State | `detail` starts with |
|---|---|---|
| 0 | idle | `IDLE` |
| 5, 8, 9, 13, 20 | printing | `PAUSING`, `PREPARING`, `STARTING`, `PRINTING`, `RESUMING` |
| 10 | paused | `PAUSED` |
| anything else, or missing | error | `UNKNOWN STATUS <n>` |

Resin meanings never apply: Centauri 8 and 9 are preparation and start, not stopped and
completed. An unknown code is reported as error rather than attention, with the raw code in
`detail`, because nothing is known about it and it must block every action. `job_id` and
`job_name` are `TaskId` and `Filename`; `progress` is the layer fraction while printing or
paused. `nozzle_temperature` is `TempOfNozzle`, `bed_temperature` `TempOfHotbed`, and the
enclosure temperature appears in `detail`. The notes do not give tick units, so
`seconds_left` is always omitted.

### What Print can do

Centauri printers are monitoring only. The notes show commands for start, pause, resume, and
cancel, but there is no vendor contract for their fields, effects, or replies on FDM firmware,
so Print never sends upload, start, pause, resume, or Stop. Preparation, every confirmation
challenge, and every action route are refused with an explanation, and
nothing but status requests and keepalives reaches the printer.

Resin printers accept printer-level Stop of the live job, using command 130 from the
specification. Print slices FDM G-code only, while resin printers need CTB or GOO files made
by a resin slicer, so preparation and Start are refused: send resin jobs from that slicer or
from the printer, then monitor and Stop them here. Pause and resume are refused too. Their
routes act on, and return, a job this companion started and is tracking, and Print never
starts resin jobs; Stop is the one control the job API defines for work started elsewhere,
and it is bound to the live job you confirmed. Pause or resume on the printer itself.

Stop requires fresh status, a printing or paused state, and the same `TaskId` and `Filename`
you confirmed. Print sends command 130 once and waits up to 10 seconds for the reply with the
same `RequestID` and `MainboardID`. A nonzero `Ack` is reported with its meaning from the
specification (busy, file not found, and so on). A lost connection or missing reply reports
an [uncertain](#words-used-here) outcome; the command is never resent, and a reconnect never replays it. After an
accepted reply, Stop waits up to 25 seconds for a report of the same task in substate STOPPED
(8) with no active print activity. A report naming another task, or COMPLETED (9) for the
same task, is never taken as the Stop outcome.

Testing uses a simulated SDCP printer on a test-owned loopback server. Before relying on
these printers, check on real hardware: whether resin firmware answers status requests sent
before its `MainboardID` is known (set `mainboard_id` if it does not), whether it accepts the
learned `Id`, the default ports, how often it pushes status unasked, how `CurrentStatus` and
`TaskId` look after a Stop, and, for Centauri, whether status 8 appears while idle, as one
example in the notes suggests, and which further status codes the firmware uses.

## Snapmaker 2.0 and J1/Artisan

Controls: none, including bed clearance, for both kinds.

Print monitors two older Snapmaker families. Both are monitoring only: Print reads status
and never uploads, starts, pauses, resumes, cancels, or stops a job. Each uses the transport
Snapmaker documents for its networked models:

- `kind = "snapmaker-2"` is the Snapmaker 2.0 series (A150, A250, A350), over the HTTP API
  Snapmaker described on its
  [forum](https://forum.snapmaker.com/t/do-snapmaker-2-0-devices-have-a-webpage/5455/4/).
- `kind = "snapmaker-j1"` is the Snapmaker J1 and Artisan, over SACP on TCP, from Snapmaker's
  [SACP documentation](https://github.com/Snapmaker/Snapmaker-SACP/tree/main/docs).

The Snapmaker U1 uses neither; it has its own kind, `snapmaker-u1`.

```toml
[backend]
kind = "printers"

[[printers]]
kind = "snapmaker-2"
id = "a350"
name = "Workshop A350"
model = "Snapmaker 2.0 A350"
host = "192.168.1.50"
# port = 8080 # Optional; defaults to 8080.

[[printers]]
kind = "snapmaker-j1"
id = "j1"
name = "Snapmaker J1"
model = "Snapmaker J1"
host = "192.168.1.51"
# port = 8888 # Optional; defaults to 8888.
```

`host` is the printer's hostname or IP address, without a scheme or path; `port` replaces
the default. There is no discovery or network scan, although Snapmaker documents a broadcast
one: configure the address yourself. Neither source describes TLS, so the connection is plain;
keep these printers on a trusted local network. Print never slices for these printers, so
they take no `slicer` and no slicer profiles, and every other printer field is refused.

### Snapmaker 2.0

The first status read sends `POST /api/v1/connect`, which the user must confirm on the
touchscreen. While the request waits, the printer shows `offline` with `detail` asking you to
tap Confirm. The wait is bounded at 60 seconds: if the printer has not confirmed by then, Print
keeps no connection, releases any token it received with `POST /api/v1/disconnect`, and shows
`offline` with `detail` saying to approve the request on the touchscreen and retry. The next
status read at least 30 seconds later sends a new request; reading status again is the retry.

The connect reply carries a token. Print keeps it in memory only, never logs it, and never
puts it in a response, an error, or `detail`; a printer value that repeats it is shown as
`(withheld)`. Status is `GET /api/v1/status` with the token as the `token` query parameter,
every 10 seconds. A reply is fresh for 30 seconds; after that, or with no live reply, the
printer is `offline`. If the printer refuses the token once it has been accepted, the
connection ends and the next status read requests a new one, which needs confirming again.

| `status` | State | `detail` starts with |
|---|---|---|
| `IDLE` | idle | `IDLE` |
| anything else, or missing | error | the value, sanitised and at most 32 characters, or `UNKNOWN STATUS` |

Snapmaker's description shows only `IDLE`, so no running, paused, or progress state is
inferred from any other value; it stays an error until the value is documented. `detail`
then lists the connect reply's `series`, `headType` (shown as reported), and an enclosure
when `hasEnclosure` is true. The published example reports `headType` as a number, and
Snapmaker has not published what the numbers mean, so a numeric head type is shown but not
interpreted: check the installed head yourself. A `headType` given as text that names a
laser or CNC head means the machine is not a printer right now, and an idle printer then
shows `attention`. The head is never guessed from `series` or the product name. Positions
and offsets in the status reply are not shown.

Print does not send `POST /api/v1/disconnect` when it shuts down; the connection is simply
dropped.

### Snapmaker J1 and Artisan

Print keeps one TCP connection per printer, opened at the first status read, and sends only
two documented requests every 10 seconds: module info (command set `0x01`, command `0x20`)
and machine info (`0x01`, `0x21`), addressed from the software peer (0) to the controller
(1). Packets follow Packet.md and Types.md: `AA 55`, a little-endian length of the bytes from
byte 7 to the end, version 1, a CRC-8 of the first six bytes, sender, attribute, a sequence
number that increases with each request, command set and ID, the payload, and the TCP/IP
checksum of bytes 7 onward. A packet is used only once it is complete and both checks pass;
anything else is skipped. A reply is applied only if it is an acknowledgement addressed to
the software peer with the sequence, command set, and command ID of a request from the
latest round, so a late reply to an earlier request is ignored.

The documentation describes no pairing or handshake for network clients. If the printer
does not answer within 3 seconds of connecting, it shows `offline` with `detail` saying that
Snapmaker has not published how these printers pair with network clients; check the
touchscreen for a connection request. Print keeps the connection open and keeps asking, and
a later reply is used normally. A module list is fresh for 30 seconds; after that, or after a
reconnect until the new connection answers, the printer is `offline`. Reconnects back off from
1 second, doubling up to 30 seconds.

Snapmaker has not published the J1 or Artisan print state; its documentation leaves the
3D-printing commands unfinished. So Print never reports `idle` or `printing` for these
printers:

| Installed modules | State | `detail` starts with |
|---|---|---|
| A printing module (ID 0 or 13), with any others | busy | `PRINTING MODULE` |
| CNC, laser, other, or unknown modules only, or none | attention | `NO PRINTING MODULE` |
| A nonzero result, or a list that cannot be read | error | `UNREADABLE MODULES` |

`detail` names each module with its ID and firmware version, then the machine model and
firmware version from machine info, and ends with why the state is what it is. The
documentation does not say how the module list is counted, so Print reads it with a one-byte
count, a two-byte count, and no count, and uses it only when every reading that fits the
reply exactly gives the same list.

### Why there is no control

Snapmaker's 2.0 description documents only connect, status, and disconnect. The SACP
documentation leaves the 3D-printing commands unfinished and describes no network pairing.
Without a published contract for uploads, starts, pauses, resumes, and stops, Print sends
none of them. Preparation, every confirmation challenge, and every
action route are refused with a message saying so, and nothing but the requests above
reaches the printer. Use the touchscreen or Snapmaker Luban to run jobs.

### What needs a real printer

Testing uses simulated printers on test-owned loopback servers. Before relying on these
printers, check on real hardware:

- Snapmaker 2.0: whether `POST /api/v1/connect` waits for the touchscreen or answers at once
  and refuses status until confirmed (both are handled), what a refused or pending request
  returns, whether the token expires without other traffic, whether `POST /api/v1/disconnect`
  takes the token in its form body, the `status` values besides `IDLE`, and what `headType`
  numbers each head reports.
- J1 and Artisan: whether network clients need a pairing step, the CRC-8 variant (Print uses
  polynomial 0x07 with initial value 0), whether the length field counts bytes 7 to the end
  as Print does, whether requests should go to the controller (1) or the screen (2), how the
  module list is counted, and which module IDs a J1's print heads report.

## Stop a printer and clean staged files

A send already underway and the status checks that establish its outcome are not cut off.
Duet’s pause before Stop may finish, but Stop itself must begin within the original four seconds.
After the backend action returns, saving and cleanup follow their own limits.
This includes deleting staged PrusaLink files after a refusal.
Pause and Resume follow the shared deadline on PrusaLink, OctoPrint, Moonraker (including Snapmaker U1), Bambu and Duet (including DSF).
Unsupported controls remain unavailable.
Live-identity reads use the same limit regardless of the bed-clearance polling interval.

A Stop refused before sending is not recorded as stopped and adds no bed check.
This includes an expired deadline, changed live identity, or unsupported control.
On the command line it exits with status 1, like other refusals.
For a shell example distinguishing `sent: false` from an uncertain outcome, see
[When nothing was sent in the farm guide](farm.md#when-nothing-was-sent).
A deadline refusal gives the deadline message on standard error and in the JSON `error` field.
A Start explicitly refused before sending preserves a still-fresh bed acknowledgement and adds no history start time.
A concurrent Stop still requires a new bed check.

The running service already saves tracked jobs in its private data folder and reloads
them on restart. It reconciles attempted executions with fresh status before control.
Status and history reads retain staged files, including after a terminal outcome.
Explicit Cancel, Stop, or forgetting a job may delete only the recorded unique file
staged by Dutchman, after fresh status establishes it is no longer live.
Forget a completed job to request cleanup. Service GET and HEAD requests do not run
expiry cleanup; the periodic worker and mutating requests still expire old jobs. Uploaded ready jobs are
also cleaned when cancelled before Start or forgotten. A cleanup failure is reported in
job `detail` while preserving its outcome; inspect printer storage before removing a file.

## Releasing

Dutchman Print is not released. No release may be published before testing on a real
printer using the [hardware checklist](hardware-checklist.md). Simulated tests alone
do not satisfy this project rule.

Every push to `main` and every pull request also builds `dutchman-print` in release mode on
Linux, macOS and Windows. The binaries are kept for 14 days as the CI run's artifacts
(`dutchman-print-Linux-X64`, `dutchman-print-macOS-ARM64`, `dutchman-print-Windows-X64`), for
trying a change without building it; they are test builds, not releases. For example:
`gh run download <run-id> -R dutchman-cad/print -n dutchman-print-Linux-X64`.

The `Release drafts` workflow builds on pushed `v*` tags and through `workflow_dispatch`.
The tag must exactly match the workspace version in `Cargo.toml` (for example, `v0.1.0`). A manual
run on a branch only keeps build artifacts; a run on an existing version tag also creates
a draft. The workflow never creates a tag, publishes a release, or marks one as latest.
An existing draft or published release for that tag is refused, rather than replaced.
A tag also needs a completely green CI run on `main` for its commit. If one target fails, rerun
the failed jobs; no draft is created until every archive has its checksum, its files, and an
executable program.

A release candidate uses `X.Y.Z-rc.N`, with `N` counting from 1; other pre-release forms are not
supported yet. Its draft is marked as a pre-release, which a final `X.Y.Z` draft never is.

1. On `main`, set the version in `Cargo.toml` to `0.1.0-rc.1`, and update `Cargo.lock` to match.
2. When CI is green on that commit, tag it `v0.1.0-rc.1` and push the tag.
3. For the next candidate or the final `0.1.0`, change the version again and tag the new commit.

The version is changed for each candidate so that the program's `--version`, the archive names,
the folder inside each archive, and the notes all name the candidate that was tested.

Archives contain `dutchman-print`, `README.md`, `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.txt`,
`RUST-LIBRARY-NOTICES.html`, and the version's changelog section as `CHANGELOG.md`, with an adjacent SHA-256 checksum. Linux x86_64 and
ARM64, macOS ARM64 and x86_64, and Windows x86_64 are built with `--locked`, using the
same runners and targets as Dutchman. The same changelog section supplies the draft notes.

`THIRD-PARTY-NOTICES.txt` lists the Rust crates in that target's program, with each one's version,
license, repository, and license and notice texts. `scripts/license-notices.py <target>` writes it
from `Cargo.lock` and the crates' own folders before the archive is packed. It also copies the
Rust standard library's notices from the toolchain into `RUST-LIBRARY-NOTICES.html`. The build stops and
names the crate if one has no license expression, no license text, or a license that is not on
the script's allowed list. GPL, LGPL and AGPL are never allowed. After reviewing a crate, add its
license, or its exact version with the reason, to the lists at the top of the script.

Print notes with `python3 scripts/changelog.py release X.Y.Z` (or `X.Y.Z-rc.N`). This leaves
fragments and `CHANGELOG.md` untouched; `--write` explicitly records the section and deletes its
fragments. `--write` refuses a candidate, so its fragments remain for the final release.
`--date YYYY-MM-DD` overrides the date; draft builds use the tagged commit's date when
assembling fragments. If a version section already exists, it supplies the notes instead.
After hardware testing, check the archives, checksums, and notes, then publish manually
on GitHub. Publishing is never a workflow step.

### Package managers

`scripts/package-managers.py` writes the Homebrew formula, winget manifests, Scoop manifest, and
Arch package for a final release. It only writes files: a person publishes them, after the
release itself is published. Do not add an install command to the guide before its package exists.

1. Check out the release tag, download the checksums, and write the packages into a new folder:

   ```sh
   gh release download vX.Y.Z -R dutchman-cad/print -p '*.sha256' -D target/checksums
   python3 scripts/package-managers.py X.Y.Z target/checksums target/packages
   ```

   A release candidate, or a missing, repeated, or unknown checksum, is refused and nothing is
   written. The checksums can also be in one file.
2. Try each package on its own system, and check that the program's `--version` names the
   release and that nothing runs in the background after installing.
3. Publish each one from your own account:

| Package manager | Try it | Publish it |
|---|---|---|
| Homebrew | In a local tap: `brew audit --strict --formula`, `brew install`, `brew test`, then `brew services start dutchman-print` and `stop` | Commit `homebrew/Formula/dutchman-print.rb` to `Formula/` in `dutchman-cad/homebrew-tap` |
| winget | `winget validate --manifest FOLDER`, then `winget install --manifest FOLDER` | Open a pull request in `microsoft/winget-pkgs` with the `winget/manifests` folders |
| Scoop | `scoop install PATH\dutchman-print.json` | Commit `scoop/bucket/dutchman-print.json` to `bucket/` in `dutchman-cad/scoop-bucket` |
| Arch | In `arch/`: `makepkg --printsrcinfo` matches `.SRCINFO`, then `makepkg -si` | Push `PKGBUILD`, `.SRCINFO`, and `dutchman-print-bin.install` to the AUR repository `dutchman-print-bin` |

No package starts Print by itself. Homebrew can run it with `brew services start dutchman-print`,
without `sudo`. The others point to `dutchman-print service-file`, so publish them only for a
release that has that command.

### Release checks

CI checks the changelog, script tests, and release YAML without building release binaries:

```sh
python3 scripts/changelog.py check
python3 -m pip install PyYAML==6.0.3
python3 -m unittest discover -s scripts/tests -v
python3 scripts/changelog.py release 0.1.0
python3 scripts/check-release-workflow.py
```

## Print farm queue

The `queue` command manages prepared work on a running server.
`list` shows the queue, `proposals` shows possible entry/printer matches, and
`dispatch` reviews and starts a queued entry after confirmation. When an otherwise
eligible printer needs a bed check after Stop, cancellation of a started job, or
service restart, `proposals` shows its bed-check reason. A stored refusal takes
priority; without a specific bed-check reason, the usual availability message remains.

| Message | What to do |
|---|---|
| `Stop was sent. Check the bed, then confirm it is clear.` | Inspect the bed after the job ends, then acknowledge it with a fresh Clear confirmation. |
| `A started job was cancelled. Check the bed, then confirm it is clear.` | Inspect the bed, then acknowledge it before another Start. |
| `The service restarted. Check the bed, then confirm it is clear.` | Read fresh status, inspect the bed, and acknowledge it again. |
| `Stop requires another bed check. Check the bed, then confirm it is clear.` | Wait for Stop to finish, inspect the bed, and acknowledge it again. |
| `Stop is pending. Read fresh status and acknowledge the bed again.` | Wait for Stop to finish, then read status and review a new Clear confirmation. |
| `Check the bed, then confirm it is clear.` | Inspect the bed and approve a separate Clear confirmation. |

A running server can keep a FIFO queue of prepared jobs in its private data folder.
Queue commands connect to `--server http://127.0.0.1:8730` by default; they use
`DUTCHMAN_PRINT_PASSWORD` and `--user dutchman` when the server requires login.
Start the server with the farm's config, then use another terminal:

```sh
dutchman-print queue add bracket.3mf --printer workbench --target any
dutchman-print queue add bracket.3mf --printer workbench --copies 20
dutchman-print queue list
dutchman-print queue proposals
dutchman-print queue move ENTRY_ID 0
dutchman-print queue dispatch ENTRY_ID --printer workbench --bed-clear --yes
dutchman-print queue remove ENTRY_ID
dutchman-print queue remove ENTRY_ID --unstarted-copies
```

`queue add --job JOB_ID` queues a job the service already has, without sending the file again; see
[Find and start a waiting job](#find-and-start-a-waiting-job). It takes `--target`, `--profile`,
`--kind`, and `--copies`, but not a file, `--printer`, or `--plate`.

Queue commands print text. With `--json`, before or after the subcommand, they print the
server's reply as one JSON document instead; use that in scripts.

- `list` shows each entry's position (the number `move` takes), part, target, state, estimated
  time, and id, then the number of entries and their total time. The state is `waiting`,
  `needs a bed check on` a printer, or `may have been started, check the printer`. A last refusal
  is shown below the entry. Long part names are cut to the terminal's width, and in a narrow
  window an entry takes two lines. Nothing is cut when the output goes to a file or a pipe.
- `proposals` shows which part would go to which printer, with the exact `queue dispatch`
  command. If a printer only needs its bed checked, the command includes `--bed-clear`.
- `add`, `move`, `remove`, and `dispatch` say in one line what happened. A failed or
  [uncertain](#words-used-here) dispatch prints its full message on stderr and exits with 1.

`list` contacts no printer, so a bed check comes from the last status read; `proposals` reads
every printer first. Control characters in names are shown as spaces.

`add` uploads through the existing preparation route using `--printer`'s presets;
The queued job is named after the file (`bracket.3mf`), so its Start question says which
part it is. `--target` is a printer id or `any` (the default for a model). An
[already sliced file](#already-sliced-files) goes to `--printer` by default. If it names a printer
model, `--target any` or another printer's id lets it go to other printers of the same kind that it
was sliced for; see [Sliced files on several printers](farm.md#sliced-files-on-several-printers).
A file that names no model is refused for another target, and `--profile` is refused for every one.
Optional `--profile` and `--kind`
filters narrow matching. Printers must share the preparation printer's kind and
resolved printer, print, and filament presets; absent presets must also match.
Printers using Cura must share the same [Cura files](#slicer) instead.
A different printer gets a separate preparation and tracked job before Start review,
so its own tooling and readiness checks still apply. Review physical compatibility
of printers sharing presets before confirming.

`--copies` queues the part 1 to 100 times (default 1) from one upload and one slicing run.
Each copy is its own entry with its own tracked job, so each needs its own Start review and
bed check, is started at most once, and gets its own history record. Either all copies are
added or none, also after a failed save or a restart. `list` numbers them (`copy.label` in JSON), for
example `bracket.3mf, 3 of 20`; the numbers stay when other copies leave the queue. The copies
share their files, which are deleted when no queued or tracked job needs them. A copy that goes
to a different printer is prepared for that printer first, as described above.

Proposals walk entries in FIFO order and configured printers in order. They skip
busy, offline, uncleared, incompatible, and monitoring-only printers, and propose each
printer only once. An unmatched entry does not block later entries with other targets.
Proposals themselves reserve nothing and never start anything.
A queue refusal before its new backend attempt reports `sent: false` for that request;
an earlier uncertain Start stays reserved and must still be checked at the printer. An attempted dispatch
reserves its bound printer while the entry remains queued, even before telemetry reports
printing and after an [uncertain](#words-used-here) failure. Unless Start explicitly reports nothing was sent,
a failed or uncertain entry keeps that printer reserved until you remove it from the queue,
so the printer gets no proposals until then:
read the tracked job, check the printer, and then run `queue remove`. Matching fails closed if an attempted entry's bound printer cannot be resolved.
Positions for `move` are zero-based.
`remove` removes queue membership, retaining prepared and tracked job records.
With `--unstarted-copies` it removes every copy queued together with that entry, except those
that may have been started. Any of the copies can name the group.
`list` and `proposals` send GET requests; `remove` sends DELETE. These CLI requests
send no body.

Dispatch requests a fresh server-issued Start challenge. The person must still check
the bed; `--bed-clear` requests its own separate Clear challenge and approval first.
Without `--yes`, each summary is shown for terminal approval. `--yes` approves those
same challenges. Fresh status, per-printer controls, reviewed bytes, and bed checks
remain mandatory. Stop, or Cancel of a job that started, blocks matching and Start for
the whole printer, including sensor-ready beds. Read fresh status and acknowledge the bed after it
finishes, even if it failed, unless the action explicitly reports that nothing was sent.
Restored prepared jobs also need a new bed check.
After challenge preparation, an entry stays bound to that printer;
to change it before any attempt, remove the entry and queue its original job again.

Successful dispatch removes the entry and returns the tracked job. A refusal leaves
it queued with a reason, visible in `queue list`. Requesting proposals clears a previous refusal when that entry has a compatible ready printer
available in FIFO order. Old reasons never prevent matching. A confirmed dispatch
also clears the old reason before attempting Start; a new refusal replaces it.
An explicit backend refusal before sending reports
`sent: false` in API and queue CLI JSON errors and clears the attempt marker,
releasing the printer reservation. The CLI also prints `Nothing was sent to the printer.`
on stderr for typed not-sent failures of Start, Stop, Cancel, Pause, Resume and queue
dispatch, including without `--json`. The extra line is omitted when the message already
contains “nothing was sent”, “[not sent](#words-used-here)” or “was not sent” (case-insensitive). Other failures omit that line; absence does not
establish delivery. Both kinds of failure exit unsuccessfully.
Read fresh status and request a new confirmation
before dispatching again. The [API not-sent inventory](print-api.md#not-sent-message-inventory)
lists the service wording, starting with the messages that can come after something was sent. If the cleared marker cannot be saved, restart retains the
reservation. Restart never dispatches that reserved entry automatically; a saved
not-sent refusal still requires fresh confirmation and a new bed check.
Otherwise, once a backend Start attempt begins, dispatch is durably
blocked from retrying that entry, even after failure or restart. Read its `prepared`
job's status and reconcile any uncertain result before deciding what to do next.
The service retains queued job files beyond normal expiry; removing or successfully
dispatching an entry releases that retention. Queue order, bindings, reasons, and
attempt markers survive restart, but bed acknowledgements do not. The queue is limited
to 5,000 entries; matching has a 30-second deadline.

### Queue completion forecast

```sh
dutchman-print queue plan
dutchman-print queue plan --clear-minutes 10 --away 22:00-07:00 --suggest
```

The queue command `plan` reads a snapshot without moving or starting jobs. `--clear-minutes`
is the time to clear a bed, 0 to 1440 minutes (10 if you leave it out). `--json`
prints the same report for scripts. Jobs whose Start was already tried are left
out of the forecast.
Text dates use the client's local time; JSON dates use UTC. Away hours use the
server's local time zone and must differ. The calendar horizon is 31 days.
Unknown durations and paused or offline printers leave completion unknown. Each job's
line explains a missing printer or estimate, including the queue's saved refusal when
one is available. For example, a material mismatch can say "Needs PETG on workbench."
Jobs with no duration say "No estimate." and make later times on that printer unknown.
Equal choices keep queue order and printer configuration order.

Prints may finish while you are away. Clearing waits until someone is back and needs
an uninterrupted `--clear-minutes` interval before the next start. Away hours follow
local daylight saving changes: a repeated hour occurs twice and a skipped hour does
not occur. The forecast accepts at most 1,000 entries and 10,000
entry-printer combinations; a larger farm is refused before matching. Forecast reads
have a ten-second deadline, release the queue lock before matching, and run the
schedule calculation separately from machine actions.
Suggestions group filament profiles and put longer prints first, and show existing
`queue move ID POSITION` commands only when their calculated result is no worse.
No suggestion changes the queue. Review it before applying its commands.

### Fuzzing

Developers can run `scripts/fuzz-run.sh all 60` with
nightly Rust and cargo-fuzz. The fifteen targets use synthetic
inputs and in-memory parsing helpers without contacting printers. Coverage includes
PrusaLink Digest challenges, Duet session-login replies, and SDCP reply/ack
envelopes. Repetier API-key reply validation is covered by its existing target. See
`fuzz/README.md` for individual targets, coverage limits and crash artifacts.

## Notifications

`dutchman-print serve` can run a program of yours when a print ends or a printer needs
attention. This is off unless the config has a `[notify]` table. This example works offline:
it adds one line to a file for each event. Replace `/home/you` with your own home folder; do not
use a folder that other people can write to, such as `/tmp`.

```toml
[backend]
kind = "simulated"

[[printers]]
id = "workbench"
name = "Workbench demo"
model = "Example printer"
fail_after_seconds = 5

[notify]
command = ["/usr/bin/tee", "-a", "/home/you/print-events.jsonl"]
events = ["done", "failed", "stopped", "attention"]
timeout_seconds = 10
```

Start the service with this config, then prepare and start a job through the API or the
SolidCraft plugin. It fails after five seconds, and a line like this is in the file within
about ten more:

```json
{"event":"failed","printer_id":"workbench","printer_name":"Workbench demo","job_name":"bracket.3mf","outcome":"failed","time":"2026-12-23T10:00:00.5Z"}
```

| Setting | Meaning |
|---|---|
| `command` | Required. The program's full path, then its arguments; at most 32 items. Batch files are not supported yet. |
| `events` | Which events run it; all four when left out. |
| `timeout_seconds` | How long it may run, 1 to 300; 10 when left out. |
| Event | `outcome` | When |
|---|---|---|
| `done` | `done` | The print finished. |
| `failed` | `failed` | The print failed. |
| `stopped` | `stopped` or `cancelled` | The print was ended by Stop or Cancel. A job cancelled before Start gives no event. |
| `attention` | `attention` or `error` | The printer began to report that state. |
| `attention` | `ended` | The print ended, but Print cannot tell how. Look at the printer. |
| `attention` | `unresolved_after_restart` | Print lost track of this print around a restart. Look at the printer. |

The program gets the event as one line of JSON on standard input. `job_name` is null when
unknown, and `time` is UTC. The event has no addresses, keys, serial numbers, or file paths.
Print starts the program directly, not through a shell. Names appear only in that JSON,
never in arguments or environment variables. The program does not get the service's own
`DUTCHMAN_PRINT_` environment variables, and its output is discarded.

Each ended print is announced once, from [print history](#print-history). A print recorded
while the service was down is announced when it starts again, and prints from before
notifications were turned on are not. If the service stops while the program is running, the
program is ended and that event is not sent again. Jobs run from the command line are
announced by a service that uses the same data folder and has that printer in its config.
Print looks for changes at the `--clearance-interval-seconds` interval, 5 seconds by default.
With `attention` in `events` it also reads every printer's status that often.

`attention` runs the program once when the state begins, not on every status read. A printer
already in that state when Print first sees it gives no event. A failed print can give both
`failed` and `attention` when the printer also reports an error.

Notifications never delay a print, Stop, Cancel, or shutdown. One program runs at a time for
each printer and up to 16 events wait; after that the oldest are dropped. A missing program,
an error exit, or a program that runs too long gives a log line and is not tried again. A
program that runs too long is ended, on Linux and macOS with the programs it started.
A damaged `notify.json` is logged, and announcements start again from that moment.

## Read-only checklist command

The `check` command is read-only. Run `dutchman-print check <printer>` for one configured printer. It reads status twice,
showing state, detail, nozzle and bed temperatures, elapsed milliseconds against a
4,000 ms target, and whether state and detail match. A changed state can reflect real
activity; inspect it before repeating the check. Each read has a 15-second timeout.
Start with the [five-minute read-only first check](hardware-checklist.md#first-check-read-only-about-five-minutes).
This runs the automated read-only steps of the hardware checklist; manual checks remain.
The companion's HTTP API returns the same report from
[`GET /api/v1/printers/{id}/check`](print-api.md#read-only-checklist), without `--prepare`.

Add `--prepare model.3mf` (or an [`.stl`](#stl-files) or [already sliced file](#already-sliced-files)) to validate and prepare locally with configured slicer profiles.
It reports the estimate and whether any estimate metric is present, then removes the
CLI input folder. Unsupported preparation returns an error. No upload, start, pause,
resume, cancel, stop, clear or home is requested. Read protocols may require login,
status requests or monitoring subscriptions. No confirmation or bed acknowledgement is consumed.

`--json` emits an object with `printer`, `budget_ms`, `reads`, `stable_state`,
`estimate_present` and `estimate`. Each read has `step` (1 or 2), `elapsed_ms`,
`within_budget` and `status` (the normalized printer report, including state, detail
and available temperatures). Optional status fields, including `detail` and temperatures,
are omitted when unavailable. `estimate_present` and `estimate` are null unless preparation
was requested; estimate fields are `seconds`, `filament_mm`, `filament_g`, `layers` and,
for an STL, an already sliced file, or a 3MF with
objects at different heights, `note`, when available. An already sliced file also has
`sliced: true`. Budget and stability failures are reported as values, not command errors.
Read, file and preparation errors exit unsuccessfully.

`--out <dir>` saves each individual normalized status read as `<printer>-1.json` and
`<printer>-2.json`. These are backend reports before checklist aggregation, not vendor
wire dumps. Credentials are excluded by the backend report contract; private job ids,
names and paths are removed. Existing files are refused; choose a fresh folder.
If a later step fails, earlier saved reads remain available for diagnosis.

## Camera

A printer can have a camera picture at a separate address. In its `[[printers]]` table:

```text
camera_url = "http://camera-host/snapshot.jpg"
camera_user = "viewer"          # Optional HTTP Basic login; set both fields or neither.
camera_password = "CHANGE_ME"   # Keep the config private, like printer keys.
camera_rotate = 90              # Optional: 0 (default), 90, 180, or 270 degrees.
```

`camera_url` accepts HTTP or HTTPS, including a query string, without an embedded login
or fragment. HTTPS uses system certificate trust. Camera credentials are separate from
printer credentials and are never included in reports, logs, errors, or `config-check`
output. Basic credentials over HTTP require a trusted network. The printer's explicitly
configured `proxy`, when present, also carries camera requests using the same CONNECT and
address rules; an HTTP proxy requires an HTTPS camera URL, except for PrusaLink. Environment
proxy variables are ignored. Every redirect is refused; configure the final picture URL.

Set the address while creating or adding a printer with `init --camera-url URL` or
`init --add --camera-url URL`, along with the other initialization flags. Edit the private
config for the optional login and rotation. These initialization commands do not fetch a picture.

The `camera` command saves one picture with private permissions:

```sh
dutchman-print camera workbench --output bed.jpg
dutchman-print camera workbench --output bed.jpg --force
```

An existing output file is refused unless `--force` is present. The bytes are kept as received,
so choose `.jpg` or `.png` to match the camera; Print does not convert or rotate them.
The API serves the same picture from `GET /api/v1/printers/workbench/camera`. Open this path
at your Print service's address in a browser to see it. It needs the same login as other API
reads. Printer JSON includes `camera: true` when configured, or `false` otherwise.
`X-Camera-Rotate` gives the rotation number for a viewer; the pixels remain unchanged.

Only JPEG and PNG bytes are accepted, regardless of the server's image header. For an
MJPEG multipart stream, Print reads the first complete picture and closes the connection.
A fetch has a five-second total deadline, an 8 MiB total body limit (including multipart
framing), and bounded response and multipart headers. PNG chunk checksums (up to 4,096 chunks) and image framing
are checked; pixels are not decoded. SVG, video, and other formats are not supported yet.

Each running service keeps just the latest complete picture in memory per printer. It sends
at most one camera request per printer at a time and starts at most one per second. Concurrent
reads and reads within that second return the last picture immediately, with its age in
milliseconds in `X-Camera-Age-Ms`. A failed refresh also returns the last picture with its
original age, but never one older than 30 seconds. Until a first picture succeeds, those reads return 503 and ask you to try again.
**Always check the age: a cached picture may be old.** The standalone command makes its own
single fetch; it does not share the service's cache. Pictures are not saved by the service,
and camera handlers are cancelled during shutdown. Slow cameras do not hold printer locks
or delay status, Start, Stop, or Cancel.

Find the camera's **snapshot/still image URL**, rather than a web page containing a player.
These are typical places to look. They have not been tried with real cameras yet:

- OctoPrint: the webcam settings may list a snapshot URL, often a camera service path such
  as `http://camera-host/webcam/?action=snapshot`.
- Klipper frontends with a camera service: the webcam settings may show a snapshot address,
  often `/webcam/?action=snapshot` on that server.
- A separate IP camera: look in its web settings or vendor manual for an HTTP JPEG/PNG
  snapshot address and a viewer-only login. The path varies.

A picture is only shown. It is never proof that the bed is clear and never acknowledges
clearance or confirms an action. Check the actual bed yourself and keep the existing fresh
bed-clear acknowledgement and action confirmation steps. A camera can be stale, obscured,
or aimed at the wrong printer.

## Forward proxies for printers

PrusaLink, OctoPrint, Moonraker (including WebSocket monitoring), Duet, and
Repetier-Server accept an optional `proxy = "http://proxy-host:3128"` or
`proxy = "https://proxy-host:3128"` in their printer table. Both require an
explicit port. Print opens a CONNECT tunnel. An HTTP proxy requires an HTTPS
printer URL, except for PrusaLink, which also accepts HTTP; an HTTPS proxy
supports HTTP and HTTPS printer URLs.
For an HTTPS proxy, Print first verifies the proxy hostname and certificate
using system trust, then sends CONNECT inside TLS. For an HTTPS printer it
also verifies the printer hostname and certificate in a separate TLS session
inside the tunnel, using the same settings as a direct connection.
No certificate exceptions are added.
Proxy connections have a three-second deadline and an 8 KiB reply-header limit.
Refusals distinguish authentication (407), access rules (403), and upstream
availability (502), without including proxy addresses or credentials.

For Basic proxy authentication, use `http://username:password@proxy-host:3128`
as in any URL: write `%40` for `@`, `%3A` for `:` and `%25` for `%` in the name or password.
Keep the configuration private.
With an HTTP proxy, the proxy connection and Basic proxy credentials are
unencrypted; use it only on a trusted network. With an HTTPS proxy, Basic
credentials are sent only after proxy TLS verification. Use
`https://username:password@proxy-host:3128` to protect them in transit.
An HTTP printer's traffic, including PrusaLink over HTTP, is encrypted only as
far as an HTTPS proxy, and not at all through an HTTP proxy.
If proxy TLS verification fails, install a normally trusted proxy certificate
and check that the proxy URL hostname matches it.
Forwarding plain HTTP requests without CONNECT is not supported yet.
Proxies are explicitly configured; environment proxy variables are not read.

## Test coverage

CI on main includes an Ubuntu coverage job using `cargo llvm-cov -p dutchman-print
--summary-only`. Its job summary lists coverage by source file; a coverage failure does
not fail CI, but it blocks a release. State mapping unit tests use synthetic replies, including unknown states
and conflicting readiness signals. They do not establish compatibility with real hardware.

The GitHub Actions **Fuzz** workflow also runs every Sunday at 06:00 UTC.
Start it manually from **Actions → Fuzz → Run workflow**; optional `seconds`
sets the duration per target (default 300, allowed 1–3600). Open a target job
for logs, and download `fuzz-<target>` from the run summary for failing inputs
(retained 14 days). Setup failures and timeouts may have no artifact. See
`fuzz/README.md` for reproduction, minimization and matrix maintenance.

The **Mutation testing** workflow runs every Sunday at 08:00 UTC, after the
fuzz schedule, and can also be started with **Run workflow**. It uses
`cargo-mutants` to check whether tests catch changes to `safety.rs`,
`confirmation.rs`, `printers_stop.rs` (Stop), and `queue.rs` (job queue) across
24 independent safety shards. A second job covers printer dispatch in
`printers.rs`, `printers_duet.rs`, and `printers_repetier.rs` across 48 shards.
Each run tests a quarter of the mutants, chosen by its run number, so four runs in a
row cover them all. That is about 7 of roughly 700 safety mutants and 4 of roughly 800
dispatch mutants per shard. Each shard has a 120-minute limit, and each mutant's tests
have 900 seconds; shard times still need confirmation from a full run.
At most six shards run at once. Open the final
summary job for combined outcome counts and every missed mutation with its
source location across both jobs. Download `mutants-<shard>` (safety) or
`mutants-dispatch-<shard>` (dispatch) artifacts for each shard's
`mutants.out` and full report, or `mutants-summary` for concatenated outcome
lists (retained 14 days). Missed and timed-out mutants are advisory; build, baseline test,
tool failures, and incomplete shards still fail the workflow.

A simulated printer with `fail_after_seconds` outside 1–31536000 is refused with a correction to choose a value in that range.

## Documentation link checks

The offline `docs_links` integration test checks relative links and heading anchors in
README.md, AGENTS.md, every docs/*.md file, and fuzz/README.md. Run it with
`cargo test -p dutchman-print --test docs_links`. External URLs are skipped.

Programmers can use [OpenAPI 3.1](openapi.json) and the dependency-free
[Python and JavaScript clients](../clients/README.md). Six short examples cover Stop,
monitoring, queueing, history export and completion webhooks. Each machine action
requires a fresh review with the exact question returned by the caller; nothing
retries a changing request automatically. See the [programmer start](print-api.md#start-for-programmers).

The [HTTP API specification](print-api.md#request-rejection-details) lists request schema
rejections and body limits. Its route tables are checked against the
server declarations by `tests/api_docs.rs`.

The synthetic secret-redaction regression matrix checks status and refused pause
commands through the backend, HTTP API and command line. It also inspects history
when a record is written. Printer credentials must stay private on malformed or
refused replies and connection failures.

## Exit codes

Every subcommand (including each `queue` operation) follows this table:

| Exit code | Meaning |
| --- | --- |
| 0 | Success, including `--help` and `--version`. |
| 1 | Refused: safety checks, unsupported actions, missing jobs or printers, or required confirmation. |
| 1 | Printer unavailable: a requested operation could not reach or use the printer. |
| 2 | Usage error: unknown command or option, missing required argument, invalid argument value, or conflicting flags detected by the argument parser. |
| 1 | Config error: configuration cannot be located, read, or validated; invalid initialization settings. |
| 1 | Internal or operational error: storage, preparation, serialization, server binding, or connection to the service failed. |
| 130 | Stopped with Ctrl-C (or SIGTERM on Unix) after the job was prepared, including while waiting for confirmation. |

Ctrl-C while a job is still being prepared exits with 1. An exit code never tells you
whether a printer action was sent: read fresh status before doing anything else.

Runtime error classes intentionally share code 1. Read stderr for the reason and
next step; scripts should not infer a class by matching error text. Plain-text errors
and displayed status messages use the same 64 KiB budget as JSON errors, reserving
64 bytes for prefixes and formatting. Oversized text keeps a UTF-8 prefix; control
characters become spaces, except newlines in multiline messages. Short plain messages
are unchanged. Validation
performed after argument parsing also returns 1. Commands that do not load a
config (`init`, `find`, `queue`, and `service-file`) cannot fail because the global config file is missing.
Not every class applies to every command: for example, `init` contacts no
printer unless you ask it to read a Bambu certificate, and a network search that fails during
`init` is not an error.

Success means the requested command completed, rather than that a physical print
finished. Listing can succeed with offline printers in its report. Declining an
interactive confirmation is a successful no-op; `print --json` without `--yes`
successfully prepares without starting. A noninteractive action requiring
confirmation fails with 1. `serve` returns 0 on a graceful shutdown and 1 if it
cannot start or stops with an error. These codes describe the CLI, not HTTP status
codes or job outcomes in the API.

## Look into a print file

`inspect` describes a print file. `dutchman-print inspect FILE` reads text G-code,
binary `.bgcode`, or a sliced 3MF. It contacts no printer and starts no slicer.
Use `--json` for structured fields or `--layers` for streaming layer CSV.
Both summary formats include the same facts, warnings, events, command windows,
and limitations. No configuration is needed unless you choose `--for`.

`dutchman-print inspect part.gcode --for workbench` compares with the configured
printer `workbench`. Use `--config` to select the private configuration as usual.
Every point says **fits**, **doesn't fit**, or **unknown**, with a source line for
a conflicting G-code setting or movement and advice for missing settings.
It checks the build volume (bed and height), nozzle diameter, declared filament
count and materials, firmware flavor, and accepted file kind.
File-kind conflicts apply to the container rather than a G-code line. Settings
read from a 3MF's project settings likewise have no G-code line.

The build-volume check is the same one preparation uses: it follows extruding
moves, coordinate changes and arc bulges, honors `build_volume_origin`, and keeps
the same rounding and near-bed purge margins. Travel and printer macros are
not established to fit. A round bed is compared as a box. A macro or uncertain
position can leave this point unknown even when the file gives a bounding box.

Set offline material and firmware facts in the optional `file_setup` table on a
printer. `filament_profile` is a slicer preset name, so it is not treated as a
material type. For example, this complete configuration describes a demo printer:

```toml
[backend]
kind = "simulated"

[[printers]]
id = "workbench"
name = "Workbench demo"
model = "Example printer"
kind = "prusalink"
build_volume = [250, 210, 220]
build_volume_origin = [0, 0]

[printers.file_setup]
nozzle_diameter = 0.4
filament_types = ["PLA"]
firmware_flavor = "marlin"
```

`file_setup.nozzle_diameter` can describe any supported printer kind offline;
where `nozzle_diameter` is already commissioned, both values must agree.
The value must be positive and at most 10 mm. `filament_types` lists 1–64 declared
materials in tool order; each name and the firmware flavor must be plain text of
1–128 bytes. Comparisons ignore material and firmware letter case. Export a
`nozzle_diameter`, `filament_type`, and `gcode_flavor` (or Cura `FLAVOR`) comment
for the file's corresponding facts. Multiple nozzle diameters are not supported
yet by this offline check. A file may use fewer filaments than the
printer holds; materials the printer has in other positions are **unknown**. Missing
facts stay unknown. `file_setup` is only for this comparison: it changes nothing about
preparing or starting a print, and inspection never grants permission to print.

A sliced 3MF can hold several `Metadata/plate_N.gcode` entries. Without a choice,
inspection refuses ambiguity and lists plate numbers, just as preparation does.
`dutchman-print inspect plates.gcode.3mf --plate 2` selects plate 2 and reports all
available plate paths. A one-plate archive selects its only plate. Repeated plate
entries, damaged archives, and a missing requested plate are refused.
All movement, layer rows and G-code metadata come from the selected plate;
project settings fill missing metadata and are also checked for conflicts.

For a very small file, the summary begins:

```text
Lines: 12
Layers: 1
Extrusion: 2.00 mm
Travel: 0.20 mm
Highest speed: 10.00 mm/s
Preview: false
```

Metadata comments with `=` or `:` appear as settings without inventing missing
values. When declared, `summary` also gives the slicer and version, filament
length in mm and weight in grams for each material, layer height, first-layer
height, object names, and the slicer's own time beside estimated motion time.
A total for several materials is never assigned to just the first material.
Percentage first-layer heights stay in raw settings rather than being guessed.

Movement estimates cover linear moves and G17 XY arcs (`G2` and `G3`) with
relative I/J centers or signed R radii, including full circles and helical Z.
Positive E changes contribute to filament extrusion, and arc distance contributes
to total distance and time (and to travel when not extruding). Impossible radii
produce a warning naming the line. G18 and G19 planes, absolute arc centers, and
extra arc turns are not supported yet; their distance and time are excluded with
line warnings. Estimates exclude acceleration, heating and pauses and use nozzle
targets rather than measured temperatures. Layer CSV columns are layer, height
in mm, estimated motion seconds, positive extrusion in mm, nozzle target in
Celsius, and fan setting on a 0–255 scale. The last observed Z is reported as height.
A warning names its first line and how many lines have it. A heater left on can
mean a cut-off file or a printer macro that inspection cannot interpret.

`dutchman-print inspect first.gcode second.gcode` compares reports and names the
settings that differ, such as `settings.layer_height`. Add `--json` for structured
differences. At most 20 changes and 20 items per changed list are shown, with the
total and omitted counts. The two formats carry the same comparison facts.

Limits are 512 MiB of text or input, 64 KiB per line, and 4096 metadata,
warning, event or archive entries. Retained metadata and event command text each
have a 1 MiB cap; project settings have a 1 MiB input cap. Text and per-layer
scanning use bounded memory; binary decoding retains the bounded decoded file.
Scanning checks a 120-second deadline every 10,000 lines. No inspection reads
printer status or sends machine commands.
## Cost configuration

Cost measurements use `estimate.cost_filaments`; `estimate.filaments` keeps the
slot-based measurements used for spool tracking. Missing cost configuration never
removes spool measurements or their review notes.

Optional `[cost]` prices are used by `check PRINTER --prepare FILE --json`,
prepared-job review in `print`, job JSON at `estimate.cost`, and local quotes.
Amounts in its `cost` object are integer millionths of the named currency.
Missing inputs appear in `missing`; a partial total includes only known parts.
No currency or price is assumed. Prices accept nonnegative finite numbers
with at most six decimal places, no greater than one billion.

```toml
[backend]
kind = "simulated"

[[printers]]
id = "workbench"
name = "Workbench"
model = "Example printer"
average_watts = 100.0
per_hour = 2.0

[cost]
currency = "USD"
filament_per_kg = 22.0
power_per_kwh = 0.20
failed_share = 0.05

[cost.materials]
PETG = 26.0
```

Each `[[printers]]` entry may set `average_watts` for power consumption and
`per_hour` for hourly machine wear.
`failed_share` is a surcharge on known filament, power, and machine costs,
from zero to one. `config-check` names unknown cost settings and their line;
correct a misspelled key before running again. `[cost.profiles]` maps filament
profile names to prices per kilogram. A filament uses its profile price first,
then its `[cost.materials]` price, then `filament_per_kg`. Separate weights from
the slicer are kept for each filament. If the slicer supplies only total weight,
the material split is unknown: only the general price applies, with a note.
No equal split or material density is assumed. Every part is truncated to integer
millionths before summing; displayed decimals have six places.

When a tracked job ends, Print saves its cost using the prices configured at
that observation. The private `cost-<hash>.json` file beside history is separate
from the history journal. Later price changes never change that saved cost.
For failed, stopped, cancelled or unresolved work, cost uses the last known
progress, to about one percent, and is marked as an estimate. Without progress, the missing measurement
is named and the total is incomplete. A job cancelled before Start has zero cost.
A damaged, oversized or unavailable cost file leaves cost absent; Stop, Cancel
and history remain available. Restore a valid cost backup if needed.

`history --json` includes optional `cost` on each priced record. `history --csv`
adds cost columns when at least one selected record has a saved cost; cells for
unpriced jobs are empty. Monetary CSV columns use integer millionths and text
cells are protected against spreadsheet formulas.

`cost` sums saved costs, with optional inclusive `--since` and `--until` RFC 3339
timestamps and `--by printer`, `--by month` or `--by material`. Currencies stay
separate. Material groups include only filament cost; other parts and unknown
splits are listed as `unallocated`. Jobs without saved costs are counted and
named. `--with-current-prices` explicitly calculates those jobs with today's
prices when measurements are available, and names them in the output. Missing
progress on older failed or stopped jobs remains unknown. Read `history` or job
status to observe a finished print before requesting its saved cost report.

```sh
dutchman-print --config config.toml history --json
dutchman-print --config config.toml history --csv
dutchman-print --config config.toml cost --since 2026-12-01T00:00:00Z --until 2026-12-31T23:59:59Z --by printer --json
dutchman-print --config config.toml cost --by month --with-current-prices
dutchman-print --config config.toml cost --by material
```

Use `quote` under `cost` for an individual quote.
`cost quote FILE --printer P --copies N` runs the configured local slicer in a
private job folder. It creates no printer connection and sends no printer command.
Choose a local STL or 3MF and a configured slicer; size-based simulator estimates
are not used for quotes. `--margin PERCENT` adds a markup to the total for all
copies (zero by default, at most 1000 percent, six decimal places). Copies must
be from 1 to 1000000. `--json` includes unit cost, cost for all copies, margin
amount and final total, with missing inputs named. A partial quote is not a
complete selling price. Temporary quote files are cleaned up after the quote.

```sh
dutchman-print --config config.toml cost quote bracket.stl --printer workbench --copies 3 --margin 12.5
dutchman-print --config config.toml cost quote bracket.3mf --printer workbench --copies 3 --json
```

## Terminal watch and shell tools

Run the `watch` command, `dutchman-print watch`, against a running `serve` for a read-only farm view.
Use `--server http://127.0.0.1:8730` and `--user dutchman` to select the service;
its password comes from `DUTCHMAN_PRINT_PASSWORD`, as for queue commands.
The view shows printer states in words, progress, minutes left, expected end in
your computer's time (or UTC, marked `Z`, when its time zone is unknown), the queue, recently ended prints, and service messages. Estimates are measured from
the report time, never presented as a countdown on stale data. Paused jobs have no
expected end until they resume. Unknown values say `not supported yet` or `unknown`.

The picture below is checked against the pure renderer by
`watch::tests::stored_pictures_and_guide_are_the_actual_view` (40 columns by 10 rows).

<!-- watch-picture -->
```text
Dutchman Print | live | UTC
Printers 1-1 of 1
> Workbench: printing
  [##--------]  25% 2m left; end 00:02Z
Queue (0): empty
Last ended: none
Messages: none


Tab/arrows choose; Enter details; ? s q
```
<!-- /watch-picture -->

The interactive view fits terminals from 40x10 up, checks size on each redraw, and
shows the selected printer's page when the farm has up to 64 printers. Below that
size it asks for a resize or `--plain`. It redraws only changed rows, at most twice
per second. Service reads use the farm page's pace: five seconds while active,
thirty seconds while quiet, after the previous read finishes. Reads have a twenty
second deadline and a 2 MiB reply limit. Unavailable sections retain their previous
values with a stale message. Watch owns no service locks or printer connections.
A slow watch or broken output pipe does not stop the service or block Stop or Cancel.
Advisory `care_due` reminders appear in messages, printer details and plain output.
A damaged care file never turns a watch read into a requirement for Stop or Cancel;
use `doctor` to check the file without changing it.

| Key or option | What it does |
|---|---|
| Arrows, Tab, Shift+Tab | Choose the next or previous printer, wrapping across pages |
| Enter | Toggle details: reported temperatures, file, layers, slots, notes, last error, and backend detail |
| `?` | Toggle help |
| `s` | Show the selected printer's exact `stop` command, including explicit global config/data paths, for a POSIX shell in another window. Backslash-newline continues long commands. Confirm there; this key sends nothing |
| `q`, Ctrl+C | Leave; the terminal mode, cursor, and original screen are restored |
| Ctrl+Z / resume (Unix) | Restore the terminal before suspending; redraw on continuation |
| `--no-color`, `NO_COLOR` | Disable color; the words and selection marker remain |
| `--plain` | Print changed snapshots as ordinary lines; also automatic when input or output is not a terminal. No escape codes and no key reading; suitable for screen readers |
| `--until idle` | Exit 0 only after a fresh report shows at least one printer, every printer idle, and an empty, freshly read queue. Offline, paused, busy, and attention printers do not count as idle |
| `--until done:JOB` | Track a service job id; exit 0 for `done`, 1 for failed, cancelled, or unresolved (`ended`). An expired/missing job or a required read that fails three times in a row exits 1; never infer success from a disappearing job |
| `--bell` | Ring when a newly ended print appears after the initial history read, and once when an `--until` watch exits, including a failed outcome. Bed-clear events do not ring |

Invalid arguments exit 2; output errors exit 1. Ctrl+C exits 130. Watch never starts,
stops, cancels, pauses, resumes, or acknowledges anything. It writes no saved state.
Terminal control characters from printers and files are neutralized with the same
terminal text protection as other commands. Names keep their accents, Greek, Cyrillic,
CJK characters and emoji. Columns count terminal cells; long lines end with `…`
without splitting a wide character or a combining sequence. Controls, bidirectional
overrides and isolates, hidden formatting, and combining marks without a base are
replaced with spaces. `printers`, `queue` and `history` text output use the same name
protection and cell widths where columns are aligned.

On Unix, watch uses the first nonempty setting among `LC_ALL`, `LC_CTYPE` and `LANG`.
It must name UTF-8 (such as `C.UTF-8`). Otherwise watch names fall back to ASCII question marks.
On Windows names are shown as they are, whatever the code page; only one of these
settings naming another encoding turns the question marks on. Below 40 columns or 10 rows, watch shows a one-line resize notice.
Resizing clears the old picture before drawing the new one. Uncatchable
SIGKILL and SIGSTOP cannot restore a terminal; use `reset` after a forced kill.

The `completions` command writes the setup for `bash`, `zsh`, `fish` or `powershell`.
For example, save `dutchman-print completions bash > print-completion.bash` and
`source print-completion.bash`; in zsh, run `compinit` first. Fish can source its
output; dot-source the generated PowerShell file in your profile. The shell calls
the hidden `_complete` command, which uses the real command tree for commands,
flags, and fixed choices. Printer ids come from the local config; job ids from local
job directories; queue ids from local `queue.json`. These are suggestions and may
include expired jobs or miss jobs in another service's data folder. Set the normal
`--config` / `--data-dir` or environment variables to select local files. ID lookups
have a 150 ms budget and bounded file reads; a damaged or unavailable file yields
no suggestions. Completion never contacts a service or a printer, waits on a
service lock, or writes files.

The `manpage` command, `dutchman-print manpage > dutchman-print.1`, writes a roff manual from the same
command tree, including subcommands, arguments, and help. View it with
`man ./dutchman-print.1`. Both shell setup and manpage work without a config.
## Printer care

Care reminders are local metadata, shared by the CLI and the running service in the
same `--data-dir`. They never contact a printer, refuse a print, or start anything.
Use your printer's manual for actual care procedures and safe handling.

```sh
dutchman-print care add --printer workbench --name "Clean the nozzle" --hours 200
dutchman-print care add --printer workbench --name "Inspect belts" --days 30
dutchman-print care add --printer workbench --name "Inspect filament path" --grams 5000
dutchman-print care list --due
dutchman-print care done TASK_ID --note "Inspected and cleaned cold"
dutchman-print care log --printer workbench
dutchman-print care remove TASK_ID
dutchman-print care suggest --printer workbench
```

Every care command accepts `--json` before or after its subcommand. `list` includes
all tasks unless `--due` is supplied. `add` requires at least one of `--hours`,
`--days`, or `--grams`; any interval reaching its limit makes the task due, including
exactly at the limit. Hours and grams accept positive numbers (up to 1,000,000 hours
and 1,000,000,000 grams); days are whole numbers from 1 to 365,000. Names allow
1–256 bytes, notes up to 1,024 bytes, with no control characters. `add` also accepts
`--note`. There is no new configuration key.

A new task begins counting at creation. `done` resets only that task and records its
note and completion in the care log. Without `--note`, its existing note is kept.
Days mean elapsed 24-hour periods, independent of local time zones and daylight saving.
A backward clock adds no elapsed time and cannot move a completion backward; verify
the clock if a reminder seems late. `suggest` shows ready commands for general habits,
not any maker's instructions, and adds nothing.

Known print hours count recorded durations of done, stopped, cancelled, and failed
jobs. Unresolved outcomes remain separate: “plus up to … h that Print lost track of.”
That number uses a recorded duration or, when missing, the job's estimated duration;
it is an indication, not a guaranteed upper bound on actual machine use. Missing
estimates cannot establish hours and are counted separately as jobs with no usable
duration estimate. Cancelling an unstarted ready file adds no usage. Filament is estimated grams from done jobs only;
partial jobs and missing estimates are counted as jobs with unknown filament use.
Filament totals round to millionths of a gram. Implausible durations over 366 days
and per-job filament estimates over 1,000,000 grams are treated as unknown.
Only work observed in Print's history is counted; outside or unrecorded printing
is not supported yet. Care metadata is not a calibrated machine-hours meter.

`printers --json` adds `care_due`, an array of due task names, when there are any; text output adds one
care line for each printer with due tasks. Ready job estimates and Start reviews get
one advisory note (the first eight names, with guidance to read the full list).
Completing care clears the reminder on the next report or review. No machine safety
check or print behavior changes.

Private `care.json` keeps running totals per printer and execution checkpoints,
so normal history rotation at 10,000 records and service restarts keep counting
without counting an execution twice. CLI and service writers share a separate lock.
The store allows 1,000 tasks, 256 printer totals, 10,000 completion log entries
(newest retained), and 8 MiB. Unknown saved fields are ignored. Totals before this
feature was installed are limited to the history still available. A damaged or
oversized store is renamed to a unique `care.damaged-*.json` file, a warning is
logged and returned by `care list`, and a fresh store can accept tasks. Recreate
tasks after reviewing the copy; older totals cannot be recovered from a rotated
journal. An unwritable store reports a warning; Stop, Cancel, and history continue.
If care storage remains unwritable through history rotation, totals for records
that leave history cannot be recovered. Fix storage promptly and inspect the printer
rather than relying on overdue calculations during that gap.


## Statistics

The `stats` command, with optional `--since` and `--until` (RFC 3339 times) and `--by` (`printer`,
`material`, `file`, `weekday` or `month`), for example `dutchman-print stats --by material`, reads local history and statistics.json without loading printer configuration or connecting to a
printer. Select the service's data folder with `--data-dir`. Text is the default; `--json` returns
one report and `--csv` writes RFC 4180 rows with CRLF, quoting and the history export's spreadsheet
formula guards. CSV includes group totals and a TOTAL row; JSON and text also include findings,
weekly utilization, estimate factors and coverage notes. Dates select terminal observations in
`[since, until)`; groups and weeks use UTC, regardless of local clock changes.

`stats --week` summarizes the last complete Monday-to-Monday UTC week, as plain text suitable
for mail or a post. It cannot be combined with `--since` or `--until`; it also accepts `--json`,
`--csv` and `--by`. Print never sends mail or posts this text itself.

Counts exclude bed acknowledgements. Success is done divided by all terminal records, with
unknown outcomes separately counted and included in the denominator. Hours and durations include
pauses; average and longest time use only known durations. Estimated weight counts only successful
prints with positive, finite estimated grams. It is not measured consumption. Missing estimates
stay unknown. Real-minus-estimated time compares successful prints with both durations known.
Busy time unions overlapping start/end intervals per printer, clips them to the requested period,
and divides by that period's overlap with each week. No interval means no utilization row.

Material groups use the saved filament preset label. Filament chemistry for old history, arbitrary
backend failure text, and slicer identity for already sliced inputs are not supported yet. Missing
facts appear as unknown. Only exact approved reason messages are saved; no cause is guessed from
an outcome or a filename. File comparisons match input basenames, which do not prove equal bytes.
Success drops compare the last 14 days with the preceding 14 days and include both sets of counts;
there is no minimum sample count or claim of statistical significance.

Statistics keeps private running totals in `statistics.json` as records leave the 10,000-record
history. The archive is saved before count- or size-based rotation and replay of every archived row is suppressed after restart. The file is
limited to 16 MiB; unknown fields are ignored. Damaged state is put aside as
`statistics.damaged-<random>.json`, with a durable `statistics-recovery.json` gap marker, rebuilt from retained records, and marked incomplete. Restore
a valid backup for older numbers. If saving the archive fails, history still rotates to record new prints;
totals for records that leave history during that failure can be lost. Fix storage
promptly and keep a private backup. Stop and Cancel never wait for statistics storage.
Unfiltered totals include the archive. Date filters, findings, estimate factors and busy weeks
cover retained history only; older date-filtered statistics are not supported yet. Reports say so.
There are at most 4,096 distinct groups plus an overflow group per dimension. Diagnostic groups
beyond 4,096 are omitted. The pure calculator accepts at most 100,000 records; recorded durations
above 366 days are treated as unknown and interval expansion is limited to 1,000,000 pieces.

After at least ten successful prints with known times, a printer/slicer pair gets the median
real/estimated factor, capped to 0.25–4. API job reads and uploads add `estimate.usually_seconds`
when advice can be read promptly; CLI preparation says “Usually ...” beside the slicer's own time.
The original `estimate.seconds` stays unchanged. Missing, slow or damaged history just omits advice.
This is presentation only and never changes Start, confirmation, readiness or retries.

Set `[server] metrics = true` (as a TOML table/key) to enable `GET /metrics`; the default is off.
It uses the API's login, origin and host rules. It exports fixed state/outcome labels, recorded
print hours, queue length and the age of its last successful fleet status read. There are no
file, job, material, printer-name or address labels. Scrapes may read status, never send commands.
See [the metrics reference](print-api.md#farm-statistics-and-metrics) for names and limits.

## Home Assistant and MQTT

Optional outbound-only MQTT telemetry runs with `serve`. It never subscribes or accepts
commands. Start, Stop, Cancel and shutdown do not wait for the broker. Broker failures
retry with waits growing from one second to at most one minute.

```toml
[backend]
kind = "simulated"
slice = false

[[printers]]
id = "demo"
name = "Demo"
model = "Example"

[mqtt]
host = "broker.example"
port = 8883
tls = true
ca_file = "/path/to/broker-ca.pem"
user = "print-status"
password_file = "/path/to/private-mqtt-password"
topic_prefix = "my_print_farm"
discovery = true
```

`port` defaults to 1883, `tls` and `discovery` to false, and `topic_prefix` to
`dutchman_print`. Use a unique prefix per service, with letters, digits, underscores or
hyphens. TLS requires a PEM CA file and checks the broker hostname. For a local plaintext
broker set `tls = false` and omit `ca_file`. Use `password` or `password_file`, never both;
keep credentials in private files. Trailing line endings in password files are removed.
Give this account publish access only to its prefix and `homeassistant/sensor/`.

The `mqtt` command has one action: `dutchman-print --config config.toml mqtt check`, to connect, publish one retained
`<prefix>/check` test value, and remove it after acknowledgement. It times out after ten
seconds; an interrupted check may leave that test value to clear at the broker.

Retained `<prefix>/printer/<hex-encoded-id>/status` JSON contains state, detail,
progress (%), seconds_left (s), expected_end (RFC 3339), job_name, nozzle_temperature
and bed_temperature (°C), and needs_clearing. `last_read_at` is the RFC 3339 time of
that printer's last good read; it is omitted until a good read exists. Other unavailable
values are null. Expected finish times are based on that reading, so they do not drift
forward while a printer cannot be read.
`<prefix>/queue_length` and `<prefix>/last_ended` describe the farm. Changed payloads
publish at most once every two seconds; reconnect republishes current values.
`<prefix>/availability` is online while connected; the retained last will is offline.
Each printer also has a retained `<prefix>/printer/<hex-encoded-id>/availability` topic:
`offline` until its first good read and after 60 seconds without one, then `online` on its
next good read. Changes appear on the next publication; broker delays can delay delivery.
Home Assistant discovery requires both farm and printer availability, with stable prefix/printer/field identifiers
and device entries. Retained status values remain the last observation while offline;
do not treat them as current measurements.

MQTT reuses good status reads made by the service for other requests, bed checks and
notifications. Notification reads do not extend a bed acknowledgement; their
`needs_clearing` is null until the shared safety policy reads status again.
It adds one read at startup and, only when a printer's last reading is older than 15 seconds,
at most four a minute. It never rereads printers at the two-second publication cadence.
History contents are read once at startup and only again when the history file changes;
the publication timer checks file metadata without opening the history contents.

A private `mqtt-discovery.json` manifest enables retained discovery removal after printers
leave the config on restart. A damaged manifest is kept beside it as
`mqtt-discovery.damaged-<number>.json`, with one log message per service run; it may require
manual cleanup of retained discovery topics. If a damaged copy cannot be kept, the
original is left untouched and manifest saving is disabled for that service run.
Keep the same prefix and broker when removing printers. Prefix/broker migrations and
turning MQTT off require manual removal of the old retained topics.

This has not been tried with a real broker or Home Assistant yet. Please report what doesn't work.

## Messages on your phone

Add one or more `[[messages]]` tables, up to 16, to send print events without writing
an executable script. `[notify]` programs remain supported separately. Delivery runs
beside the service, takes no machine-action lock, and never starts a print. Stop, Cancel
and shutdown do not wait for a destination, disk read, retry wait or quiet hours.

The destination and credentials are secrets. Keep the config private. Set `address` or
`address_file`, and `token` or `token_file`; the file forms read at most 4096 UTF-8 bytes,
trim surrounding whitespace and require regular private files (mode 600 on Unix).
Use absolute file paths to avoid depending on the service's working directory. Unknown
fields inside a destination table are ignored for compatibility; check spelling.

The formats below have not been tried with the real services yet. Run `dutchman-print messages test` first.
These complete destination examples need your own topic, webhook or chat credentials.

```text
[[messages]]
kind = "ntfy"
address = "https://ntfy.sh/your-private-topic"
token_file = "/home/you/.config/dutchman-print/ntfy-token"
events = ["done", "failed", "stopped", "attention", "queue_empty"]
printer = "bench" # optional: only this configured printer
quiet = "22:00-07:00" # local time; overnight ranges work
per_hour = 20
preview = false # opt-in: pictures leave this computer
```

```text
[[messages]]
kind = "discord"
address_file = "/home/you/.config/dutchman-print/discord-webhook"
# File contents: https://discord.com/api/webhooks/your-id/your-secret
preview = false
```

```text
[[messages]]
kind = "slack"
address = "https://hooks.slack.com/services/your/secret/hook"
```

```text
[[messages]]
kind = "telegram"
address = "your-chat-id"
token_file = "/home/you/.config/dutchman-print/telegram-token"
preview = false
```

```text
[[messages]]
kind = "webhook"
address = "https://messages.example.com/events"
token = "your-bearer-token"
preview = false
```

| Setting | Meaning and default |
|---|---|
| `kind` | Required: ntfy, discord, slack, telegram or webhook. Email is not supported yet. |
| `address` / `address_file` | Required: one URL, or a Telegram chat ID; the file form keeps the value outside the config. |
| `token` / `token_file` | Optional bearer credential; required bot token for Telegram. Choose one form. |
| `events` | Defaults to done, failed, stopped, attention, queue_empty; choose any nonempty subset. |
| `printer` | Optional exact configured printer ID; omitted means every printer. |
| `quiet` | Optional HH:MM-HH:MM range in the time zone of the computer that runs the service; equal endpoints mean no quiet interval. |
| `per_hour` | 1–100 logical messages per rolling hour, default 20. HTTP retries belong to the same logical message. |
| `preview` | False by default. Optional existing PNG for ntfy, Discord, Telegram and webhooks. |

`dutchman-print messages list` shows each kind, events, filter presence, quiet hours,
hourly limit, preview setting, and last result (`sent`, `failed`, or `not tried`). Addresses,
file paths, credentials and private printer IDs are withheld. `config-check` includes the
same safe configuration summary in its JSON `messages` array and summarizes it in text.

```sh
dutchman-print messages list
dutchman-print messages test --kind ntfy
```

`messages test`, the `test` command, asks you to type `yes` and then sends one clearly
marked test to each matching destination. It updates the last result. Tests bypass quiet
hours and hourly limits and contain no picture. An empty selection sends nothing.

Messages contain the printer and file labels, known duration, and reason/outcome.
Message text leaves this computer, including file labels. Preview pictures are also
private design information: none are read or sent unless `preview = true`. Only a locally
prepared job's existing PNG, at most 4 MiB, is eligible. Missing, expired or damaged
previews are skipped without failing the text message. Enabling previews does not fetch
anything from a printer. Slack webhook image uploads are not supported yet; leave preview
off for Slack. Email is omitted: SMTP TLS and authentication need a separate implementation
rather than a small clear addition here.

ntfy receives plain text, or PNG with the message header (encoded when it is not plain
ASCII) and preview filename. Discord
receives JSON `content` with mentions disabled, or multipart `payload_json` and `files[0]`.
Slack receives JSON `text`. Telegram uses `sendMessage` with `chat_id` and `text`, or
`sendPhoto` with multipart `chat_id`, `caption` and `photo`. A generic webhook receives
JSON `text`, or multipart `payload_json` and `files[0]` containing preview.png.
HTTPS verifies certificates with system
trust; HTTP is permitted only when all resolved addresses are loopback or private.
No redirects are followed. Telegram must also return JSON `ok: true`; a successful HTTP
response still does not prove that a person received the message.

Quiet hours include midnight. Events collected during quiet hours or after the hourly
limit are combined into one summary carrying their count and the latest event's details.
Each destination keeps at most 100 pending events, dropping the oldest on overflow.
`queue_empty` observes saved queue transitions from populated to empty, not the end of
all live prints. With `printer`, only entries targeting that exact ID count; group targets
are not counted for that filter. Without a filter it names All printers. Transitions
that occur entirely between polls can be missed.

Each HTTP attempt has a ten-second deadline. There are at most three attempts with
one- then two-second fallback waits. Numeric and HTTP-date Retry-After are honored;
waits longer than one day end that event rather than retrying early. Redirects and
permanent HTTP refusals are not retried. Secret reads and other message file operations
have separate three-second deadlines on a bounded detached worker, so even a stuck
filesystem or resolver cannot keep runtime shutdown waiting for message work.

Phone messages accept the same capped 32 KiB history rows as filament tracking and statistics.
Private position files save pending events and the consumed history position, rate files
save the rolling hour, and result files store only sent/failed. Unknown saved fields are
ignored and reads are size-capped. An unreadable position file resets the baseline to now
and logs a fixed message; printing continues. Failed position/rate saves suppress delivery.
Save-before-send favors losing an event over replaying it after a crash. Network retries
can still duplicate a message accepted before its reply was lost. Exactly-once delivery
is not promised. Damaged rate state resets the rate window. Changing an inline address, address-file path or
printer filter creates a new position; changing the contents of an address file retains
the position. Turning a destination off retains its position;
turning it back on can announce later retained history. Retire old message state files
when removing a destination permanently.

## Several parts on one plate

Use `prepare` to put repeated parts or several models on one plate, estimate that whole
plate, and leave a tracked job ready for review. It never starts the printer. `plate`
`preview` draws the same arrangement offline, without a printer connection or slicer:

```sh
dutchman-print prepare clip.stl --printer workbench --per-plate 10
dutchman-print prepare clip.stl cap.3mf --printer workbench --per-plate 3
dutchman-print prepare clip.stl --printer workbench --fill-plate
dutchman-print plate preview clip.stl cap.3mf --printer workbench --output plate.svg
```

Set `build_volume = [250, 210, 220]` in that printer's config, in millimeters. Unknown
bed size is refused with advice to set it. `build_volume_origin` is the lowest X and Y;
for a centered rectangular bed, set negative half-width and half-depth. The volume is a
rectangular box, not a measurement of a circular or irregular bed. Commission its usable
rectangle before relying on placement. Optional `keep_out = [[x0,y0,x1,y1]]` excludes
rectangles in those same bed coordinates. Use increasing finite coordinates and at most
64 rectangles. Keep-outs apply to automatic plate placement, not to existing sliced files.

`--per-plate N` repeats **each input file** N times. Three repetitions of two files give
six parts. A file with an assembly is kept as one group; relative component positions are
preserved. `--fill-plate` adds complete input groups until the next group cannot fit,
up to 200 parts. Use either flag. There are at most 32 input files, 200 instances,
64 MiB of source files together, 64 MiB of model XML per 3MF, and 600000 vertices,
triangles, or expanded points per model. Larger or more complex models are not supported yet.

Both commands accept `--spacing` (default 2 mm between brims), `--brim-width`, and
`--margin` (default 5 mm from the bed edge). Each accepts finite values from 0 to 1000 mm.
For several parts, leaving out `--brim-width` reserves the brim from the chosen print preset,
including inherited settings. A width you type must be at least that known brim; a smaller
value is refused before slicing, with both numbers and advice. A larger value reserves more
room. Reserving space here does not change the slicer's settings.

When the preset cannot be read, an inherited value is missing, or the brim is automatic,
Print says the width is not known and asks for `--brim-width`. Check the slicer and type a
width; `--brim-width 0` explicitly chooses no brim space when the brim is unknown. One-model
plates keep their previous default of 0 mm. Orca presets use the same inheritance lookup
as slicing. Prusa print INI files and vendor bundles supply literal brim widths. Cura can
supply a literal brim line count and line width; expressions and extruder-specific adhesion
settings are not supported yet for this lookup, so they require an explicit width.

For example, two 40 mm cubes with 2 mm spacing and no bed margin fit side by side in
82 mm with no brim. An 8 mm preset brim makes each reservation 56 mm wide: together they
need 114 mm. They cannot fit on a 100 by 100 mm bed; the refusal names the 8 mm preset
brim reservation. The picture and JSON answer show the same reserved width and whether it
was typed or came from the preset.

Supports, skirts,
purge structures, tool-head clearance, and sequential-print clearance are not modeled.
Review those in the slicer. Placement uses rows first, then bottom-left candidates and
quarter turns around Z. It uses conservative rectangles around convex XY footprints;
it may refuse an arrangement that a person could fit more tightly. A five-second
processing deadline and a fixed search cap refuse unusually expensive arrangements.
It does not split an oversized request into several plates.

The private generated 3MF uses millimeters, one resource set per source model, and build
references for copies. Every group is moved down to Z 0. STL has no unit: millimeters
are assumed. Core 3MF units, mesh geometry, components, build transforms, object names,
base materials, and material color groups are retained. Other extensions, textures,
external model files, forward component references, and slicer project 3MFs with their
own settings are not supported yet: export a plain core 3MF or STL. Already sliced
G-code, binary G-code, and sliced 3MF cannot be multiplied or combined; use the original
models. Preview is a top view, with the front of the bed at the bottom, showing millimeter bed
dimensions, footprints, brim boxes, and names. It creates a new private SVG and refuses an existing output path.

`prepare` returns a JSON job with `estimate.parts`, a count note, optional `estimate.brim_width`
and `estimate.brim_width_source` (`typed` or `preset`), and the estimate for
**the entire plate**. The simulator's estimate remains a demo based on file size; it is
not a physical estimate of repeated geometry. Real slicers must confirm that every
instance is present, positions are preserved, nothing is outside the bed or keep-outs,
materials are mapped correctly, and time and filament estimates cover the whole plate.
Generated plates bypass Print's automatic PrusaSlicer centering; missing-part checks
remain strict. This path has not been tried with a real slicer.

The API accepts the same fields on its existing job upload; send repeated multipart
`file` fields for different models, after a plate field such as `per_plate`. See [plate preparation](print-api.md#plate-preparation).
Queue `copies` counts parts: for a plate with ten parts, `copies: 30` queues three
executions, each with ten parts and its own review and bed check. Omit `copies` to queue
one complete plate. A remainder is refused; prepare a smaller plate separately. Ordinary
single-part jobs still take 1–100 copies. A plate permits 1–100 whole executions
(up to 20000 parts) and must target its original printer, rather than `any`: prepare it
again for another bed. The command line accepts up to 100 total parts per request;
the API accepts the larger whole-plate totals described above. An omitted target for
a placed plate uses its preparation printer. Queue copy labels show the part range;
existing copy numbers identify the execution. Stop, Cancel, confirmation, and bed-clear rules are unchanged.

## Print something again

Repeating a generated plate keeps all its parts together. With `again --queue`, leaving
out `--copies` queues one whole plate. An explicit `--copies` counts parts, as with
`queue add`, and must be a whole multiple of the plate's part count. Each queue entry's
time, filament and cost estimates describe the whole plate. A forecast uses the
reviewed job for its bound printer and never authorizes or retries Start.

Retention is off by default. To keep the inputs and preparation options of prints that
start, add this to the private configuration, then restart the service:

```text
[history]
keep_files_gb = 5
```

`keep_files_gb` is a whole number of decimal gigabytes; `0` turns new retention off.
**This keeps copies of models on this computer**, in the private data folder's
`kept-files/` directory. Inputs are named by SHA-256 content hash, with one copy per
content, separate from the bounded options index. Files and metadata are private like
job storage (0700 directories and 0600 files on Unix). Do not enable this on a computer
where models must not remain after a print.

Copying starts in background work after Start succeeds. A copy failure, full disk, or
unreadable retention index never blocks Start, Stop, or Cancel. Incomplete copies are
never offered for repeat; a restart retries recorded interrupted copies from their
original job inputs when these are still available. Retention is best effort: leave the
service running until history says `can_repeat: true`. It cannot recover an original
input that has already expired. The index holds 10,000 prepared jobs (the
oldest are forgotten first) and 16 MiB; inputs have the ordinary 200 MiB limit.

Find a finished print and use its `job_id` as `HISTORY_ID`:

```sh
dutchman-print history --json
dutchman-print again HISTORY_ID
dutchman-print again HISTORY_ID --printer workbench
dutchman-print again HISTORY_ID --printer workbench --copies 3 --queue
```

`again` talks to the running service, like `jobs` and `queue`: it accepts `--server`,
`--user`, `DUTCHMAN_PRINT_PASSWORD`, and `--json`. Run it against the service using the
same private data folder as history. Without `--queue`, it returns a new ready job;
several copies require `--queue` (1–100). With `--queue`, it returns new queue entries
bound to the selected printer. It prepares only: it never starts or dispatches a job.
Queue a ready job with `queue add --job JOB_ID`, then use `queue proposals` and
`queue dispatch` as usual. Every copy has a new id and review, needs fresh confirmation
and the ordinary bed check, and goes through all current file and printer checks.
Old confirmations do not authorize the new jobs.

The exact retained input is hash checked while copying into a new job's own input
folder, before ordinary preparation. Missing, damaged, or evicted files are refused;
choose the original file and prepare again. The previous preparation's options, name,
and plate are retained. The new review names changed printer/model/bed configuration,
nozzle configuration, and configured slicer or preset selection. Changes inside an
installed preset or slicer program are not compared; always review the new estimate
and current slicer settings. Changing printers still applies every current compatibility
check, and already sliced files must fit the selected printer.

While files are kept, history JSON gives `can_repeat` and `repeat_reason`: file not kept, removed for space,
damaged, or printer no longer configured, and `history` as text ends each
print's line with its ID and the same answer. A removed printer can be overridden with
`--printer`. CSV export keeps its existing columns. The history only checks that a file is
there with the right size; its content is checked when you print it again.

The `kept-files` command lists or removes the retained models locally, without connecting to
a printer:

```sh
dutchman-print kept-files
dutchman-print kept-files --json
dutchman-print kept-files remove HASH
dutchman-print kept-files remove --all --yes
```

The list gives content hash, byte size, and last use (Unix seconds). Removal asks first
on a terminal; `--yes` confirms it for scripts. Removing retained models does not remove
history or prepared job inputs. The least recently used retained files go first when the
limit is reached. A new preparation copies its verified bytes under the retention lock;
then queued and running jobs use their independent private job inputs, which retention
never removes. Disabling retention does not erase old copies: use `kept-files remove`.
## Projects

The `project` group has `check`, `new`, `add`, `list`, `show`, `queue`, `mark`, and `remove`.

A project is a TOML list of parts to make over several days. It records wanted, printed,
printing, queued, failed and missing counts, plus unresolved jobs that must be reconciled
before replacement. See [Projects in the farm guide](farm.md#projects) for a worked example.

```text
name = "Camera mount"

[[parts]]
file = "models/bracket.3mf"
count = 4
material = "PETG"
printer = "any"
note = "Check the fit before making the remaining copies."
[parts.options]
filament_profile = "My PETG"

[[parts]]
file = "plates.gcode.3mf"
count = 2
material = "PLA"
printer = "bambu"
[parts.options]
plate = 2
```

Name, file, count and material are required. Printer defaults to `any`, note to empty,
and options to the ordinary job options (`printer_profile`, `print_profile`,
`filament_profile`, `name`, `plate`, `slot_map`). Text fields allow 1–256 plain bytes (note may be empty);
counts allow 1–10000. Material is a label: choose the corresponding filament preset in
options when slicing. Already sliced files retain their own settings. Several parts can
refer to the same sliced 3MF with different plate numbers and independent counts.
Plate support is exactly the ordinary job preparation support: sliced 3MF on Bambu.

Paths resolve relative to the manifest. Files must be regular files, not symlinks or devices.
Unknown fields are ignored. `project check` reports semantic errors together with their
one-based source line numbers; fix syntax errors before later entries can be checked.
Limits are 1 MiB of TOML, 500 parts, 200 MiB per model and 2 GiB of distinct model bytes.

| Command | What it does |
|---|---|
| `project check FILE` | Check local TOML, paths, counts and options, without a server or printer |
| `project new FOLDER` | Write private project.toml from models in that folder, sorted, without recursion or overwrite; each Metadata/plate_N.gcode entry of a sliced 3MF becomes one part |
| `project add FILE` | Save the resolved manifest and file hashes in the running server's private data folder |
| `project list` | List projects and per-part counts; damaged records report errors separately |
| `project show ID` | Show counts, current and approved hashes, old-version print counts and job IDs |
| `project queue ID [--part N] [--count N]` | Prepare and queue missing copies; never Starts; count requires part, and a request queues at most 100 copies |
| `project queue ID --part N --accept-hash HASH` | Approve the exact reviewed current file hash for future copies and queue missing work |
| `project mark ID PART --printed N` | Correct printed to 0–10000000; later completed jobs still count once |
| `project remove ID` | Hide the saved project and refuse further queueing; keep its queued/running jobs and accounting |

`--server URL`, `--user USER` and `--json` apply to every project command. The service
commands use the same `DUTCHMAN_PRINT_PASSWORD` authentication as queue commands.
Check and new work locally without config. Before the first `project add`, name one folder in
the service's config and restart it:

```text
[projects]
folder = "/home/me/print-projects"
```

The service reads project files only inside this folder, because anyone who may use the service
can name a file. Links and `..` can't lead out of it. Put the manifest and its models there, on
the service's computer; add sends the manifest's full path. Without the setting, the service
adds and queues no projects. Generated files start with material `unspecified`,
count 1 and printer `any`: edit these before adding a project.

Saved projects use private atomic JSON files under `projects/` in the service data folder.
They keep the imported specification, original and approved hashes, job links, terminal
outcomes and manual corrections. Editing the original manifest does not edit an imported
project: add the revised manifest as a new project. File content changes require an explicit
current hash approval after project show; missing files cannot be approved. Completed
old-version jobs remain visible, and manually corrected counts have no known file revision.

Only successful tracked job IDs count, once; failed, stopped and cancelled jobs do not.
Uncertain or missing outcomes remain unresolved and reserve their copy, never automatically
resend Start. If queueing failed after preparation, read project show and explicitly Cancel
its unresolved prepared job before queueing a replacement. Removing a project stops no job;
its ID can still be shown and corrected. Up to 100 projects can be in use; removed ones
don't count, and up to 1000 records are kept. A damaged project never prevents Stop or Cancel.


### Start checks for project parts and chosen slots

A chosen `slot_map` stays with queue copies and same-printer repeats. Every new Start
checks the reviewed slot load again. Empty slots, unknown material or occupancy, and
material or color that differs from the file are refused. A changed load requires a new
preparation and review; a fresh confirmation alone does not approve the old choice.
A slot choice cannot move to another printer through `queue` or `again`: prepare the
original file for that printer and choose its slots again. Generated plates keep their
slot choice on every whole-plate execution. Slot review leaves `estimate.filaments`
(spool usage) and `estimate.cost_filaments` (cost measurements) separate and unchanged.

Project parts also recheck their original file before Start, including after the queue
prepares a part for another printer. If the file changed, read `project show`, approve
its current hash and prepare a new job. The queued old review cannot start; cancel or
remove it explicitly before queueing a replacement. Only the reserved job may execute
a project part; an unused preparation cannot supply a second project print. Each
successful project job counts once. Repeating it with `again` creates an independent
job and does not change the project's printed count. Lost replies reserve their jobs
until status establishes an outcome; they never authorize another Start.

These reads take no lock needed by Stop or Cancel. Damaged saved slot or project review
data refuses that job's Start while controls remain available. `doctor` checks saved
project records and links without changing them or displaying their contents. It caps
its scan at 1,000 entries in projects and 100,000 in projects/links; larger directories
need a private backup and review before their diagnosis can be complete.
## Watched folders

`serve` can add exports to the queue from up to eight configured `[[folders]]` tables.
It is off without those tables. Each table has an existing absolute `path`, a configured
`printer` id or `"any"`, optional `printer_profile`, `print_profile`, `filament_profile`
and `copies` (1 to 100), and `done = "move"` (default) or `"keep"`.
Run `config-check` to check folder paths, duplicates and access permissions. It checks
against `DUTCHMAN_PRINT_DATA` or the default data folder; `serve` also checks the actual
`--data-dir`. Shared-folder access produces a clear warning: anyone who can write there
can add jobs, but cannot start them. Every print still requires a bed check and Start.
See [Watched folders](farm.md#watched-folders) for a complete config, settling limits,
duplicate rules, recovery, and permission guidance. Parent path links are allowed; the
service resolves the folder at startup and after it returns from being missing. Its
resolved location must stay separate from the private data folder and its parents.

`folders` reads the running service's folder report and changes nothing. It takes
`--server` (default `http://127.0.0.1:8730`), `--user` (default `dutchman`), and `--json`;
it uses `DUTCHMAN_PRINT_PASSWORD` like `queue` and `jobs` and needs no config file:

```sh
dutchman-print folders
dutchman-print folders --json
```

The report lists each folder number and name, its last successful look as Unix seconds,
files waiting to settle or finish reading, temporary waiting reasons, recent queued files,
refused names and reasons, and any folder problem. Temporary disk or service problems
retry with growing pauses up to three minutes and do not create refusal notes. Reads
continue while bytes arrive; five seconds without progress cancels a read when its disk
responds. Other files and machine controls can proceed meanwhile. HTTP returns names only, never full folder paths. A queued report means a file
was accepted, not that it has started or is still in the queue; use `queue list` for the
current queue. A stalled folder or damaged inbox record does not hold up controls or shutdown.
## Judge finished parts

The printer's `done` outcome means it finished, not that the parts are good.
Use `result` against the running service to record what you inspected:

```sh
dutchman-print result JOB_ID good
dutchman-print result JOB_ID bad --count 2 --reason layer-shift --note 'Two pieces shifted near the top'
dutchman-print result list --printer workbench --since 2026-10-01T00:00:00Z --limit 20
dutchman-print result show JOB_ID
dutchman-print result summary --printer workbench
```

`result JOB_ID good` says every piece is good. `result JOB_ID bad` says the plate has
bad pieces; `--count` is the number of good pieces, and defaults to zero for bad.
A known plate count limits `--count`. A partial plate uses `bad`; `good` requires
all the pieces when their count is known. When the piece count is not known, a good
answer without `--count` does not invent a number. Piece counts are limited to 100,000.
The prepared file's part metadata supplies the plate count when available; it is
left unknown for files without usable counts. Per-plate G-code metadata is used
for archives; a whole-archive count is used only when it has one plate.

`--reason` accepts `didnt-stick` (didn't stick), `warped`, `layer-shift`, `stringing`,
`wrong-size`, `poor-surface`, `nozzle-clog`, `ran-out-of-filament`,
`damaged-while-removing`, or `other`. A reason is optional for bad and refused for good.
`--note` allows at most 1024 UTF-8 bytes with no control characters, including tabs
and line breaks. Notes are private saved text visible to people who can read the service.

Only a print with a recorded start and a resolved ended history record (`done`, `failed`,
`stopped`, or `cancelled`) can be judged. A stopped print may have good pieces.
For a still-running, unknown or unresolved job, wait and read its status to reconcile it.
A result sends no printer command, repeats no Start, and changes no outcome, queue
entry, bed check, or printer state.

`result list` lists resolved prints without an answer, newest first. It accepts
`--printer`, `--since` (inclusive RFC 3339 time), and `--limit` (1–10,000, default 100).
Correct a judgment by running `result JOB_ID good` or `result JOB_ID bad` again.
The newest answer counts; `result show JOB_ID` lists retained answers oldest first.
`result summary` counts good and bad pieces, reasons, unanswered prints and answers
with unknown piece counts, for the farm and by printer, filament preset and file name.
It accepts `--printer` and `--since`, but no limit. Reasons count prints, not pieces.
Unknown plate counts leave bad-piece totals incomplete; unanswered prints are never
assumed good. Unknown filament presets are grouped as `Unknown`. Files are grouped
by saved name, not by their contents. No percentage is inferred from a few answers.

All `result` commands accept `--server`, `--user`, and `--json`, with the same defaults
and `DUTCHMAN_PRINT_PASSWORD` login as queue commands. They use the service rather
than opening printer connections. `history` adds a result only when it has one, in text,
JSON and CSV; the farm page shows it in its last history entries and stays read only.
`history --summary` still describes printer outcomes; use `result summary` for quality.

Answers live in private `results.jsonl` in the service's data folder, separately from
`history.jsonl`. Corrections append lines while there is room. The journal allows
10,000 answers (including corrections), 32 MiB, and 4096 bytes per line. Before a save
would exceed the count or size limit, Print rewrites a private temporary copy, syncs it,
and replaces the journal under its own lock. It keeps all answers while there is room,
then removes the oldest corrected answers first, followed by the oldest answers for
prints no longer in history. The newest answer for every print still in history is kept.
If those answers alone leave no room, the save is refused with advice to back up results
and reduce retained history. History itself is never changed by a result save.

Preparation metadata lives separately in `result-context.jsonl`: job id, preparation
time, known piece count and chosen filament preset, without file contents or credentials.
It has a 32 MiB size limit, 4096-byte lines and a 50,000-record read limit. Before the
next preparation would pass a limit, Print replaces it with a private, synced copy under
its own lock. It keeps the newest details for each job still in history or prepared in
the last 90 days. Older records without a preparation time are kept only for jobs still
in history. Writers can compact older files of up to 100,000 lines within the same byte
and line limits. If the retained details still do not fit, no new details are saved;
results can still be saved with unknown details. For already sliced files, the filament
preset is unknown. Missing older metadata stays unknown. Unreadable, damaged or oversized
preparation metadata never prevents saving a result; its missing counts and preset stay
unknown, and `result summary` includes a warning. Details already stored in an answer
remain available even if preparation metadata cannot be read.

After a crash or a full disk, either journal may end with an incomplete line. On its
next write, Print first saves those exact bytes in the private `results.jsonl.damaged`
or `result-context.jsonl.damaged` file, syncs that backup, then removes the incomplete
line and continues. Existing backup bytes are preserved. Each backup is capped at
32 MiB; if it fills, archive it privately before writing again. If the backup cannot
be saved, the incomplete line stays in place. A corrupt complete line, or damage in
the middle, still refuses writes to that journal; back it up and restore a valid file.
Earlier readable answers remain visible with a warning, and later lines are not trusted.

Result problems never stop the service, history saves, Stop or Cancel. History display
remains available if results cannot be read; its warning is logged when it changes and
can be logged again after recovery. Result queries read capped snapshots without taking
machine, queue, state-write or history-write locks. They accept at most 50,000 history
records and two concurrent queries and disk workers. Another reader waits up to 200 ms
at each permit before a busy reply. Preparation waits at most half a second for optional
metadata. The history journal's existing retention policy is unchanged.
## Who may do what

Named service passwords let a wall screen read the farm and helpers prepare work without
starting a printer. HTTP Basic uses the access entry's `name` as its username. Keep using
HTTPS across an untrusted network. The existing `DUTCHMAN_PRINT_PASSWORD` and `serve --user`
still work, with unrestricted operate access. Without either kind of login, the existing
local service behavior remains available.

```text
[server]
view_may_stop = false

[[access]]
name = "wall"
role = "view"
password_file = "wall-password.txt"
printers = ["workbench"]

[[access]]
name = "helper"
role = "queue"
password_file = "helper-password.txt"
```

| Role | Allowed work |
|---|---|
| `view` | GET and HEAD reads. |
| `queue` | Reads, uploads, preparation, queue add, remove and move; Stop and Cancel. |
| `operate` | All of these, plus action reviews, Start, dispatch, Pause, Resume, Clear and settings. |

`[server].view_may_stop = true` also permits a view login to request and confirm Stop and
Cancel. It is off by default. Enable it for a supervised wall screen when the person nearest
the printer must be able to end a dangerous print; a read-only screen would otherwise have
no machine controls. The same fresh confirmation and reconciliation checks still apply.
Queue and view logins cannot obtain a Start review or acknowledge a bed. There is no new
settings route. A role refusal is HTTP 403 and omits `sent`: the role check does not
establish a job's earlier Start history.

Each `[[access]]` needs a unique plain name (1–64 ASCII letters, digits, dots, underscores or
hyphens), a `role`, and exactly one of `password_file` or `password_hash`. At most 64 entries
are supported. Unknown entry fields are ignored. `printers` is an optional nonempty list of
at most 64 configured IDs; omit it for every printer. Lists, history totals, job reads,
previews, uploads and confirmations respect the limit. An unavailable or out-of-scope ID
gets the same 404. Limited logins may queue only to an explicit allowed printer; queue
entries targeting `any` are not visible or editable by them. Queue refusal reasons are
omitted for limited logins so they cannot reveal other printers.

Password files are private regular UTF-8 files, 1–1024 bytes of password with an optional
final newline. Relative paths are relative to the config file. On Unix, use mode 600.
Passwords and hashes are never listed or put in error text. `password_hash` uses
`pbkdf2-sha256$600000$<base64 salt>$<base64 key>` (16-byte random salt, 32-byte key).
Use the command to make a hash; other formats are not supported yet. Password verification
uses the existing AWS-LC dependency and constant-time verification.

```sh
dutchman-print --config print.toml access add wall --role view --printer workbench
dutchman-print --config print.toml access add helper --role queue --password-file helper-password.txt
dutchman-print --config print.toml access list
dutchman-print --config print.toml access test helper --password-file helper-password.txt
dutchman-print --config print.toml access remove wall
dutchman-print history --who helper --json
```

The `access` command has `add`, `list`, `remove`, and `test` operations.
`access add` and `access test` use a hidden terminal prompt without `--password-file`;
passwords are never arguments. The commands work offline. Add stores a hash in the private
config; add and remove rewrite TOML and do not preserve comments. Restart the service to
apply a change. Existing legacy logins are named `legacy` in attribution. `history --who`
filters records whose optional `who` array contains that name; each item has `name` and
`action` (`start`, `stop`, `cancel`, or `clear`). Older and local command line records may
have no attribution. `--who` with `--summary` is not supported yet; use records instead.
Attribution uses the existing best-effort history writer, including its bounded retries;
invalid optional attribution is ignored and cannot block machine actions.

Ten wrong passwords within a minute add a one-second delay to failed attempts from that
socket address. Correct passwords are checked first and clear that address's failure
counter; successful sign-ins and correctly authenticated Stop/Cancel requests are never
delayed by this counter. Other addresses have separate counters. Forwarded address headers
are not trusted. Slicer upload keys keep their separate, printer-specific access.

### Combined access and control rules

Every HTTP route has an explicit role rule. A route without a rule is refused for every
login. View access can read reports but cannot prepare, queue, repeat, record a result,
or edit care, spools, or projects. Queue access can prepare ordinary jobs, plates, project
parts, repeats, and watched-folder exports for review; Start and queue dispatch still
require operate access and fresh confirmation. A folder export never starts a print.
Stop and Cancel use the role rules above, including `server.view_may_stop`.
They keep using credentials loaded at service startup if a credential file later becomes
unreadable; fix that file before restarting. Job review and waiting-job reads on their
confirmation path do not wait for a save or for optional feature storage.

Reports and imports that cannot enforce a printer list are **not supported yet** for
printer-limited logins: projects, results, statistics, metrics, care, spools, watched-folder
reports, queue plans, and history repeats return 404. Use a login with the needed farm
access to use them. Camera reads and ordinary printer, job, queue, and history routes
continue to enforce each login's printer list. An address that
doesn't exist returns 404.

History JSON retains both `result` and repeat advice (`can_repeat`, `repeat_reason`) when
available, along with `who`, cost, and statistics metadata. A role or scope refusal that
could concern an earlier Start omits `sent`; only `"sent": false` establishes that no
Start of that job was ever attempted. Check status before considering another Start.
