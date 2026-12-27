# Running a print farm with Dutchman Print

This guide takes you from several printers to a working farm. It is a walk-through:
each step links to [print.md](print.md) (the companion guide) or [print-api.md](print-api.md)
(the job API) for the full detail instead of repeating it.

1. [What Print does for a farm](#what-print-does-for-a-farm)
2. [Configure several printers](#configure-several-printers)
3. [Run the service](#run-the-service)
4. [The daily loop](#the-daily-loop)
5. [Bed clearance](#bed-clearance)
6. [Stopping](#stopping)
7. [History](#history)
8. [Using it from SolidCraft](#using-it-from-solidcraft)
9. [Troubleshooting](#troubleshooting)

## What Print does for a farm

Print keeps one list of your printers and prepares 3MF and STL files with your own slicer.
It also takes [files that are already sliced](print.md#already-sliced-files).
It holds prepared jobs in arrival order and suggests which idle printer can take each job.
It records finished jobs and bed checks in a history.

Optional [filament records](print.md#filament-left) track what is left on each spool, including
separate slots on a printer. Record and load a spool with `spool add` and `spool load` in the
service's data folder. Reviews warn about too little filament or a different material, but
never block a print. Finished history deducts estimated use once per job; partial prints use
last progress and unknown outcomes need a manual check. Use `spool list` and `spool set`
to inspect and correct balances. No spool command contacts a printer.

Print never starts a print by itself. Every start, pause, resume, cancel, Stop, and bed
acknowledgement needs a person to confirm it. Each confirmation is tied to what the printer
reported when the person reviewed it. If the printer changed, the action is refused.
Review its fresh status and confirm again. Proposals reserve nothing and start nothing. Nothing retries a start
automatically, including after a restart.

Print is not released yet and has been tested against simulated printers. Before you rely
on a printer, work through the [hardware checklist](hardware-checklist.md) for its kind,
one printer at a time.

## Configure several printers

A farm config uses `kind = "printers"` for the backend and one `[[printers]]` block for each
printer. Each block has its own `kind`, from this list: `prusalink`, `octoprint`,
`moonraker`, `snapmaker-u1`, `snapmaker-2`, `snapmaker-j1`, `duet`, `duet-sbc`, `repetier`,
`bambu`, or `elegoo-sdcp`. Ids must be unique (1 to 64 ASCII letters, digits, hyphens, or
underscores); a config holds at most 64 printers. Some kinds are monitoring only; see the
table in the [README](../README.md#printers) and the section for each kind in
[print.md](print.md).

This example mixes PrusaLink and Moonraker printers and uses one PrusaSlicer for both. The
keys are placeholders:

```toml
[backend]
kind = "printers"

[slicer]
kind = "prusaslicer"
timeout_seconds = 600

[[printers]]
kind = "prusalink"
id = "mini"
name = "Shelf MINI"
model = "Original Prusa MINI & MINI+"
url = "http://mini.local"
api_key = "REPLACE_WITH_YOUR_PRINTER_KEY"
printer_profile = "Original Prusa MINI & MINI+"
print_profile = "0.20mm QUALITY @MINI"
filament_profile = "Generic PLA"

[[printers]]
kind = "moonraker"
id = "klipper"
name = "Bench Klipper"
model = "Commissioned Klipper printer"
url = "http://klipper.local:7125"
api_key = "REPLACE_WITH_YOUR_MOONRAKER_KEY"
printer_profile = "Commissioned machine"
print_profile = "Reviewed print settings"
filament_profile = "Loaded material"
resume_commissioned = false
```

Make the file private (`chmod 600 config.toml` on Unix).
Print refuses group and other permissions on Unix, including write or execute permission.
To create a config for your first printer, run `dutchman-print init`.
It asks questions on a terminal and contacts nothing, except to look for printers on
the network or read a Bambu printer's certificate when you ask for it. To add each further printer, run
[`dutchman-print init --add`](print.md#add-another-printer). For a printer that only gets already sliced files,
add [`--slicer none`](print.md#set-up-a-printer-without-a-slicer). The key names for each kind are in its section of
[print.md](print.md). To look up addresses, run
[`dutchman-print find`](print.md#find-printers-on-your-network): it lists OctoPrint and Moonraker
printers that announce themselves, and with `--identify` also PrusaLink and Duet printers. It marks
those already in the config, and shows the `init --add` command for the rest. The slicer rules (named `[slicers.<name>]` tables, which kind each
printer needs) are in [Slicer](print.md#slicer), and the file location rules in
[Config](print.md#config).

Check that Print can read every printer:

```sh
dutchman-print --config config.toml printers
```

It prints one line per printer, such as:

```text
Shelf MINI: idle, Bed check needed: Check the bed, then confirm it is clear.
```

The bed note is expected from this command: bed acknowledgements are kept by the running
service (see [Bed clearance](#bed-clearance)).

## Run the service

The queue needs the running service. This starts it by hand; to start it automatically, see
[Run the service in the background](print.md#run-the-service-in-the-background):

```sh
export DUTCHMAN_PRINT_PASSWORD='choose-a-password'
dutchman-print --config config.toml serve --listen 127.0.0.1:8730 --data-dir "$HOME/print-data"
```

- **Data folder.** `--data-dir` (or `DUTCHMAN_PRINT_DATA`) holds the queue, tracked jobs,
  challenges, and `history.jsonl`. The default is in the system temporary folder, which
  system cleanup can remove, so choose a persistent private folder and use the same one
  every time. Only one server may use a folder at once. Its lock ends with the process, so
  after a power cut no lock cleanup is needed. Leave `serve.lock` in place.
- **Access.** `serve` listens on `127.0.0.1:8730` by default. Set
  `DUTCHMAN_PRINT_PASSWORD` unless everyone who can reach the port may read job names and
  control jobs; the user name defaults to `dutchman` (`--user`). See
  [Server settings and hardening](print.md#server-settings-and-hardening).
- **Messages.** `serve` writes what it did and what failed to its window. Add
  `--log-file "$HOME/print-data/print.log"` to keep the messages in a private file of limited
  size, without keys, passwords, or serial numbers. A problem with that file never delays Stop.
  See [Log file](print.md#log-file).
- **Restarts.** The queue and its order survive a restart.
  Entries keep their assigned printers, refusal reasons, and marks that Start may have been sent.
  Bed acknowledgements do not. Before control, Print compares tracked jobs with live
  printer status to establish what happened (reconciliation).
- **Shutdown.** Give your service manager at least ten seconds before a forced kill; keep any longer existing timeout.
  On Ctrl-C or SIGTERM, `serve` allows pending requests to finish and closes
  printer connections within six seconds. Shutdown itself sends no machine action.
  See [Service shutdown](print.md#service-shutdown) for service-manager settings.

## The daily loop

Queue commands talk to the running server. They use `--server` (default
`http://127.0.0.1:8730`) and `--user`, and read `DUTCHMAN_PRINT_PASSWORD` for the password.
They print readable text; add `--json` for the server's reply as JSON, for example in a script.
The full description is [Print farm queue](print.md#print-farm-queue); the routes are in the
[API](print-api.md#print-farm-queue).

### 1. Prepare and queue a job

`queue add` uploads the 3MF or STL and slices it with the presets of the printer named in
`--printer`. It then appends the prepared job to the queue:

```sh
dutchman-print queue add bracket.3mf --printer mini
dutchman-print queue add lid.3mf --printer mini --target mini
dutchman-print queue add gear.3mf --printer mini --target any --kind prusalink
dutchman-print queue add bracket.3mf --printer mini --copies 20
```

To queue a file the service already has, list the waiting jobs with `dutchman-print jobs`, then use
`queue add --job JOB_ID`. See [Find and start a waiting job](print.md#find-and-start-a-waiting-job).

- `--target` is a printer id or `any` (the default for a 3MF or STL). A named target limits the
  job to that printer.
- An [already sliced file](print.md#already-sliced-files) goes only to the printer in `--printer`
  unless you add `--target`. With `--target any`, or another printer's id, one file serves all
  identical printers: `queue add part.gcode --printer mini --target any`. See
  [Sliced files on several printers](#sliced-files-on-several-printers).
- `--kind` and `--profile` are optional filters that narrow which printers may take the job:
  `--kind` matches a printer's `kind`, and `--profile` matches its `printer_profile`.
- Printers must share the preparation printer's kind and its resolved printer, print, and
  filament preset names. A job prepared on `mini` will not be proposed to `klipper`
  because the kinds differ. To run a part on `klipper`, queue it with `--printer klipper`.
- CuraEngine has no presets. Printers using it must share the same engine path, definition, and
  settings files, in the same order, and `--profile` never matches them.
- A different printer of the same kind and presets gets its own preparation before its Start
  review, so its tooling and readiness checks still apply. Check yourself that printers
  sharing presets are physically compatible (nozzle, plate, loaded material).

- `--copies` queues a part 1 to 100 times from one upload. Either all copies are added or none.
  Each copy is its own entry: check the bed and confirm Start for every one. `queue list` shows
  which is which, for example `bracket.3mf, 3 of 20`.

To drop one copy, use `queue remove ENTRY_ID`; the others stay. To drop the rest of a batch, add
`--unstarted-copies` with the id of any copy still in the queue. Copies that may have been
started stay until you [reconcile](#5-when-something-fails) and remove them one by one.

#### Sliced files on several printers

Slice a part once and print it on any printer that is identical to the one you add it for. The
file must name its printer model, as described in
[Already sliced files](print.md#already-sliced-files); a file that names none is refused for any
target but its own printer. An entry is proposed to another printer only if the file passes that
printer's nozzle, tool, and build volume checks, and everything in this table is known for both
printers and the same. Nothing is guessed: what is missing is named, and the entry waits.

| What | Where it comes from |
|---|---|
| Kind and `model` | the configuration; the model the file names must match the other printer |
| Nozzle diameter of every tool | the printer, or `nozzle_diameter` where it reports none |
| Nozzle type | the printer (Bambu), or `nozzle_type`, such as `nozzle_type = "brass"` |
| Bed | `build_volume` and `build_volume_origin` set for both, or the size both printers report (Klipper, OctoPrint, Duet, Repetier-Server). Reported sizes must agree |
| Plate type | `plate_type` set for both, such as `plate_type = "Textured PEI Plate"`. If the file names one, it must be the same |
| Filament | a Bambu reports what is loaded; every other printer needs the same `filament_profile` |
| Firmware and its settings | what the printer reports, and the same `setup` for both on every kind but Moonraker, below |

For Klipper (Moonraker), Print compares the Klipper and controller firmware versions and every
setting that Klipper reports, macros included. Only wiring and ports, temperature control (PID), and
calibration are left out: offsets, meshes, pressure advance, input shaping, and the like. The highest
temperatures and the lowest one for extruding count. Any other section that
only one printer has keeps them apart.

No other kind reports all of its firmware settings. Print compares what there is, such as the
version and the material unit of PrusaLink and the board and firmware of a Duet. For the rest, such as
`config.g`, say it once: add the same line, such as `setup = "shelf-a"`, to the `[[printers]]`
entry of both printers, only when you know that they have the same firmware with the same
settings.

A `setup` name counts on any printer: two different names, or a name on only one of two printers,
keep them apart. Take it out when you change one of them. `filament_profile`, `setup`,
`plate_type`, and a `nozzle_type` that you set are your word, and Print cannot check them, so look
at the printer before you confirm Start. A
printer that uses Cura cannot have a `filament_profile`; give it `slicer = "none"` to share sliced
files.

Slicer presets do not count otherwise, because nothing is sliced again. For a named target,
`queue proposals` says why an entry waits. The printer you add the file for must be on and
reachable, because the other one is compared with it, again right before it prepares the file.
The chosen printer gets its own preparation of the same file with every check. A bed check and a
confirmed Start are needed as always.

If you remove the printer in `--printer` from the configuration, its entries wait: add the file
again for a printer that is still there.

### 2. Read the queue and the proposals

```sh
dutchman-print queue list
dutchman-print queue proposals
dutchman-print queue move ENTRY_ID 0
```

Proposals check the entries in queue order and the printers in config order. Each printer is
proposed once, to its earliest compatible entry. Busy, offline, uncleared, incompatible,
and monitoring-only printers are skipped, and an entry with no match does not block later
ones. An entry without a match shows a reason.

`queue list` shows what is next. Its first column is the position that `move` takes, from 0:

```text
POS  PART                 TARGET  STATE                      EST. TIME  ENTRY ID
  0  bracket.3mf, 1 of 2  any     needs a bed check on mini  1h10m00s   4f0c2a7e91d35b68a0e4c7f1d2b39658
  1  bracket.3mf, 2 of 2  any     waiting                    1h10m00s   9be1760d43fa28c5517e0dc48a62f39b

2 entries. Estimated time: 2h20m00s in total.
```

| State | What to do |
|---|---|
| waiting | Nothing yet. It waits for its turn or for a matching printer. |
| needs a bed check on mini | Check that bed, then [dispatch](#3-check-the-bed-and-dispatch) with `--bed-clear`. |
| may have been started, check the printer | Follow [When something fails](#5-when-something-fails). |

The list does not contact printers: a bed check comes from the last status read. `queue proposals`
reads them now, and gives the command to dispatch each part:

```text
bracket.3mf, 1 of 2 (4f0c2a7e91d35b68a0e4c7f1d2b39658): Check the bed, then confirm it is clear.
  After checking the bed on mini: dutchman-print queue dispatch 4f0c2a7e91d35b68a0e4c7f1d2b39658 --printer mini --bed-clear
```

### 3. Check the bed and dispatch

A configured [camera](print.md#camera) can show the bed before you act:
`dutchman-print camera mini --output bed.jpg`, or open `/api/v1/printers/mini/camera`
at the Print service. A cached picture may be old; check `X-Camera-Age-Ms`. A picture never
counts as proof or acknowledges bed clearance. Look at the printer's bed yourself: empty,
clean, the right plate. Then:

```sh
dutchman-print queue dispatch ENTRY_ID --printer mini --bed-clear
```

`--printer` must be the printer the entry is proposed for once that bed is cleared. Until
then `queue proposals` does not name the printer (`printer` is `null`) as ready, so name the one whose
bed you checked. `--bed-clear` asks for
a separate Clear confirmation first; Print then shows a Start summary, for example
`Start printing 'bracket.3mf' on Shelf MINI (idle, bed clear)?`, for you to approve. Each is
its own question. `--yes` approves both without asking; use it only in a script that
follows your own bed check. Once you review an entry for a printer it stays bound to that printer.
To change it before any attempt, `queue remove` it and add the original job again.

While Stop is pending, the printer gets no queue proposals and cannot start a queued job
or accept a bed acknowledgement. After Stop finishes, follow [Stopping](#stopping).
For Cancel and other bed checks, follow [Bed clearance](#bed-clearance).
The queue never starts the next job automatically.

Read the dispatch result before doing anything with the entry.
An attempt mark records that Start may have been sent.
A printer reservation prevents other entries from being proposed to that printer.

#### Dispatch outcomes

| Dispatch outcome | Queue entry and printer reservation | What to do next |
|---|---|---|
| Explicit “nothing was sent” | The entry stays queued with a reason; its attempt mark is cleared and its queue reservation is released. | Fix the cause, read `queue proposals`, and confirm dispatch afresh. Existing bed checks still apply. If saving the cleared mark fails, restart can retain the reservation; reconcile before removing the entry. |
| [Uncertain](print.md#words-used-here) outcome or another failure after Start was attempted | The entry stays queued with a reason and `attempted = true`; its printer remains reserved even if status says idle. | Read the `prepared` job and inspect the printer. Reconcile, then remove the entry as described under [When something fails](#5-when-something-fails). Never retry automatically. |
| Successful dispatch | The entry is removed and its queue reservation ends; the tracked job is returned. The printer's live state and bed checks still determine whether it can take another job. | Monitor the tracked job. The next entry never starts automatically; read proposals and check the bed before confirming another dispatch. |

If Start was sent but saving its result failed, do not treat the error as permission to
retry. Read the tracked job and queue, inspect the printer, and reconcile any retained
entry before removing it.

### 4. Monitor

For a screen beside the printers, open the service's address in a browser, for example
`http://127.0.0.1:8730/`. The [farm page](print.md#farm-page) shows every printer, what each queue
entry waits for, and the last history entries, and refreshes by itself. It cannot change
anything: Stop is on the printer, in SolidCraft, and in `dutchman-print stop PRINTER`.

`dutchman-print --config config.toml printers` shows each printer's state. The same
information is in `GET /api/v1/printers`, and a tracked job is in
`GET /api/v1/jobs/{id}`; for a queue entry, use its `prepared` job id. The CLI commands
`status JOB_ID` and `cancel JOB_ID` take tracked CLI job ids; `pause PRINTER_ID` and
`resume PRINTER_ID` take configured printer ids. They act on jobs started by the CLI, which keeps its
own state separate from the service. For service jobs use the API or SolidCraft, and for
pause and resume each action needs a fresh confirmation challenge
([Confirmation](print-api.md#confirmation-for-machine-actions)).

### 5. When something fails

- **Read the outcome first.** A refusal leaves the entry queued with a `reason`.
  Follow [Dispatch outcomes](#dispatch-outcomes) before deciding whether another dispatch is safe.
- **Reconcile first.** Read the entry's `prepared` job (`GET /api/v1/jobs/{id}`) and look at
  the printer. Then run `dutchman-print queue remove ENTRY_ID`. Removing an entry never
  cancels or retries anything and keeps the job records.
- **To print again after an [uncertain](print.md#words-used-here) attempt**, reconcile and remove the entry, then add the original file to the queue again.

### When nothing was sent

“Nothing was sent” or `"sent": false` in an error means this action sent no command to
change the printer. It does not mean the printer is idle or stopped: work already
running may continue. The refusal adds no action result to history and does not change
other queue entries. Read fresh status and look at the printer before deciding what to
do next; another attempt needs a new confirmation.

| Action refused as [not sent](print.md#words-used-here) | What stays the same and what to do next |
|---|---|
| Start | The job has not started from this request; no history start time is added. A still-fresh bed acknowledgement is kept. Fix the refusal's cause, then review a new Start confirmation. |
| Stop | The refusal records no stop and adds no bed check. Do not assume the printer stopped. Confirm again from fresh status; if Stop still cannot go out, use the printer's own control. |
| Cancel | The job is not cancelled by this request; no new bed check or cancellation mark remains from it. Later status reads do not send Cancel because of this refusal. Review a new Cancel confirmation if still needed. |
| Pause | The printer has not paused from this request. Bed clearance, history and queue membership are unchanged by the refusal. If still printing, review a new Pause confirmation. |
| Resume | The printer has not resumed from this request. Bed clearance, history and queue membership are unchanged by the refusal. If still paused and ready, review a new Resume confirmation. |
| Queue dispatch | The entry stays queued with the refusal as its reason. Its attempt mark is cleared and its printer reservation released; a still-fresh bed acknowledgement is kept and no history start time is added. Fix the cause, read proposals, then confirm dispatch again. If saving the cleared mark fails, restart can retain the reservation; reconcile before removing the entry. |

Existing bed checks still apply; a concurrent Stop or Cancel can require a new one, and
acknowledgements can expire. A missing `sent` field leaves sending unknown: reconcile
with the printer and tracked job, and never repeat an [uncertain](print.md#words-used-here) Start. See
[Stop: read this first](print.md#stop-read-this-first) for control timing and safety checks.

## Bed clearance

Print requires a bed-clear signal before Start because it cannot see the bed.
Normally a person checks and acknowledges it; PrusaLink `READY` can supply that signal
under the conditions below. The acknowledgement is its own confirmed action,
separate from Start, and it is recorded in [history](#history).

- The running server holds the acknowledgement; a separate command cannot keep it. The CLI
  `clear <printer>` only explains this; use `queue dispatch --bed-clear` or the API route
  `POST /api/v1/printers/{id}/clear`.
- Only idle printers can be acknowledged.
- After Stop, Cancel of a started job, or a service restart, check and acknowledge the bed before the next Start.
  This also applies to printers with a bed sensor. An idle or
  sensor-ready report cannot replace this check: Print cannot know whether parts or debris
  were left behind. A Stop or Cancel explicitly refused as [not sent](print.md#words-used-here) adds no bed check.
  Cancelling a ready job before Start does not require this extra check.
  Printer status includes `needs_clearing_reason` to explain the check; Start refusals give
  the same reason. A fresh bed acknowledgement clears the reason.
- For polling intervals, expiry, withdrawal conditions, and consumption by Start, see
  [Controls and bed clearance](print-api.md#controls).
  An explicit not-sent refusal preserves an otherwise fresh acknowledgement; a concurrent Stop still requires a new bed check.
- Printers whose own firmware reports the bed state: a PrusaLink printer in `READY` state
  normally counts as the operator's bed-clear signal; `IDLE` still needs a remote
  acknowledgement. When Stop, Cancel of a started job, or restart requires a bed check,
  `READY` also needs the fresh acknowledgement described above. Print has no bed sensor of its own.
  Clearance is not proof that nothing moved between polls.

For example, on a morning after the service restarts, yesterday's queue is still there,
but yesterday's bed acknowledgements are gone. Before dispatching the next prepared job to
the MINI, read its status, remove any overnight print and debris, and check the plate.
Once it is idle, use `queue dispatch ENTRY_ID --printer mini --bed-clear` and approve Clear,
then Start, even if the MINI reports `READY`.

Details: [Controls and bed clearance in the API](print-api.md#controls) and each printer's section in
[print.md](print.md).

## Stopping

- **Cancel a job.** Cancels a tracked job that is ready, printing, or paused:
  `POST /api/v1/jobs/{id}/cancel` with a confirmation (CLI jobs: `dutchman-print cancel
  JOB_ID`). A ready job cancelled before Start is cleaned up.
- **Stop a printer.** Stops whatever the printer is running, including work started at
  its screen or by another program, also while it is busy (such as heating) or in error:

  ```sh
  dutchman-print --config config.toml stop mini
  ```

  See [Stop: read this first](print.md#stop-read-this-first) for confirmation,
  timing, supported printers and the bed check afterwards. The `controls` list in
  `GET /api/v1/printers` says what each printer accepts.

Use the outcomes in [Stop: read this first](print.md#stop-read-this-first) to choose
the next queue step. Stop never removes queue entries or clears an attempted entry's
printer reservation, including after a confirmed Stop.

| Stop outcome | Queue entry and printer reservation | What to do next |
|---|---|---|
| Explicit “nothing was sent” | Entries and reservations stay as they were; this Stop adds no bed check. | Follow [When nothing was sent](#when-nothing-was-sent). Read fresh status and confirm Stop again if needed; existing bed checks and attempted reservations still apply. |
| [Uncertain](print.md#words-used-here) outcome | Entries and reservations stay as they were; the printer needs a fresh bed acknowledgement before another start. | Inspect the printer and read fresh status. Reconcile any attempted entry against its `prepared` job, then remove it to release its reservation. Check and acknowledge the bed before a new dispatch. |
| Confirmed Stop | Entries and reservations stay as they were; the printer needs a fresh bed acknowledgement before another start. | Inspect the bed and freshly acknowledge it. If an attempted entry remains, reconcile its tracked job and remove the entry to release its reservation. Read proposals and confirm the next dispatch yourself. |

Unattempted entries remain available for a fresh proposal once the printer is eligible.
To print an attempted part again after reconciliation and removal, add it to the queue
again. Bed acknowledgement alone does not release an attempted reservation.

If Cancel explicitly reports that nothing was sent, follow
[When nothing was sent](#when-nothing-was-sent). Do not assume the printer has stopped.

Stop always prints JSON, so a script needs no extra flag. This POSIX shell example
needs `jq`. Use `--yes` only after a person has reviewed the printer and approved
this Stop; it skips the interactive question. It sends Stop once and never sends Start:

```sh
code=0
reply=$(dutchman-print --config config.toml stop mini --yes) || code=$?
if [ "$code" -eq 0 ]; then
    printf '%s\n' 'Stop completed. Inspect the bed before acknowledging clearance.'
elif [ "$code" -eq 1 ] && printf '%s\n' "$reply" | jq -e 'type == "object" and .sent == false' >/dev/null 2>&1; then
    printf '%s\n' 'Nothing was sent. Read fresh status, fix the cause, and confirm Stop again if needed.'
elif [ "$code" -eq 2 ]; then
    printf '%s\n' 'The command was not understood. Read stderr and fix the command.'
else
    printf '%s\n' 'Outcome uncertain. Inspect the printer and read fresh status before another action.'
fi
```

Errors use `error` for the message and include `sent` only when nothing was sent.
A missing `sent` does not prove delivery: the last branch conservatively handles
uncertain outcomes, other errors, and unreadable output. Exit code 1 alone cannot
distinguish them. No branch retries an action. Never resend Start automatically.

## History

Finished tracked jobs and bed acknowledgements are saved in the data folder.

```sh
dutchman-print --data-dir "$HOME/print-data" history --printer mini --outcome done --since 2026-10-01T00:00:00Z --limit 20
dutchman-print --data-dir "$HOME/print-data" history --json
dutchman-print --data-dir "$HOME/print-data" history --csv
```

Filters combine:

- `--printer` is a printer id.
- `--outcome` is one of `done`, `cancelled`, `failed`, `stopped`, `ended`,
  `unresolved_after_restart`, or `bed_clear`.
- `--since` is an inclusive RFC 3339 time.
- `--limit` is 1 to 10,000 (default 100).

Newest records come first.
`stopped` is a tracked job ended by printer Stop.
`ended` means the printer could not establish how the job ended.
`unresolved_after_restart` means Print could not establish what happened to an attempted job
when the service restarted. Read this as uncertainty: it does not say whether it succeeded.
The API route is
`GET /api/v1/history` with the same filters as query fields. Records hold metadata only,
and the journal keeps the newest 10,000. See [Print history](print.md#print-history) and
the [API](print-api.md#print-history).

Plain text labels `ended` as “[unresolved](print.md#words-used-here)” and `unresolved_after_restart` as
“unresolved after restart”. JSON and CSV keep the codes `ended` and
`unresolved_after_restart`. The `--outcome` filter accepts either the code or the displayed
words. Use `--outcome unresolved` for `ended`.
Use `--outcome "unresolved after restart"` for `unresolved_after_restart`.
Keep the quotes so the shell passes the words as one value.

For example, plain-text `history` output for two unresolved records is:

```text
2026-10-03T01:00:00Z bench unresolved after restart Bracket
2026-10-02T01:00:00Z bench unresolved Gear
```

## Using it from SolidCraft

SolidCraft's print plugin uses the service's job API, as do the queue commands above.
The standalone job commands keep separate state, as explained under [Monitor](#4-monitor).
This section describes the Plugin API; for the plugin itself, see [dutchman-cad/plugins](https://github.com/dutchman-cad/plugins).

- The host sends the 3MF as a raw body with `Content-Type: model/3mf`. An STL uses `model/stl`,
  already sliced text G-code uses `text/x.gcode`, and binary
  G-code uses `application/x-bgcode`.
- For each machine action, the plugin's read step fetches a challenge from
  `POST /api/v1/confirmations` and returns its summary for the host's own confirmation
  dialog. Only after the person approves does the host attach a fresh `Plugin-Confirmation`
  header to the action step. Clear and Start need separate challenges and approvals.
- The queue is available over `GET/POST /api/v1/queue`, `GET /api/v1/queue/proposals`,
  `POST /api/v1/queue/{id}/confirmations`, and `POST /api/v1/queue/{id}/dispatch`
  ([API](print-api.md#print-farm-queue)). Direct job Start refuses a job that is queued or
  bound to a queue entry, so dispatch it from the queue.
- Printer `controls` tell a client which buttons to show; fresh state and confirmation still
  decide whether an action can run. See [Plugin API](print.md#plugin-api).

## Troubleshooting

Messages are quoted as Print writes them. Clients should branch on the status code; the
text is for people ([Errors](print-api.md#errors)).
Angle brackets stand for names, ids, or numbers.

| Message | What to do |
|---|---|
| `The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start.` | Inspect the printer and read the tracked job to reconcile the outcome. Never repeat an [uncertain](print.md#words-used-here) Start. |
| `Stop was sent. Check the bed, then confirm it is clear.` | Inspect the bed after the job ends, then acknowledge it with a fresh Clear confirmation. |
| `A started job was cancelled. Check the bed, then confirm it is clear.` | Inspect the bed, then acknowledge it before another Start. |
| `The service restarted. Check the bed, then confirm it is clear.` | Read fresh status, inspect the bed, and acknowledge it again. |
| `Stop requires another bed check. Check the bed, then confirm it is clear.` | Wait for Stop to finish, inspect the bed, and acknowledge it again. |
| `Stop is pending. Read fresh status and acknowledge the bed again.` | Wait for Stop to finish, then read status and review a new Clear confirmation. |
| `Check the bed, then confirm it is clear.` | Inspect the bed and approve a separate Clear confirmation. |
| `The service restarted. Ask for a new confirmation.` | Request and review a fresh challenge; confirmations from before restart cannot be reused. |
| `This job has no saved review. Prepare and review the job again.` | Prepare the job again and review it before confirming Start. |
| `Cannot keep the job files. Check the private data folder.` | Check free space, permissions, and disk health. Read the job and queue before another action. |
| `Too many saved jobs. Wait for jobs to expire.` | Wait for inactive jobs to expire before preparing another job. |
| `Too many saved jobs. Remove entries and wait for jobs to expire.` | Remove unneeded queue entries and wait for inactive jobs to expire. |
| `Safety state in safety.json exceeds its limits. Check the private data folder.` | Preserve the file and restore a valid backup as described under [Damaged private state](print.md#damaged-private-state); use Stop if needed. |
| `No compatible idle printer with a cleared bed is available.` | The entry shows this reason in `queue proposals`. Wait for a matching printer to be idle, check its bed, and acknowledge it. Check the entry's `--target`, `--kind`, and `--profile` filters and that a printer has the same kind and presets. |
| `Choose this entry's current proposed printer and confirm again.` | Run `queue proposals` and dispatch with the printer it names. If it names none because the bed needs a check, check the bed and dispatch with `--bed-clear`. |
| `This action is not possible now. Read fresh status and check bed clearance.` | The printer's state does not allow this action, for example Clear while it is printing or Stop while it is idle. Read its status and wait or choose a supported control. |
| `The proposed printer changed. Ask for a new queue confirmation.` | Read `queue proposals` again, then dispatch again. |
| `This entry is already reviewed for another printer. Remove it and queue the original job again.` | An entry stays bound to the printer you reviewed. `queue remove` it and `queue add` the file again. |
| `Bed clearance needs acknowledgement. Check the bed, then confirm it is clear.` | Look at the bed, then dispatch with `--bed-clear`. |
| `<name> is not idle. Wait before acknowledging its bed.` | Wait until the printer is idle. |
| `The printer changed. Read fresh status before acknowledging its bed.` | Read the printer's status and try again. |
| `The printer is busy or its readiness is unknown. Check printer status before starting.` | Check the printer; try again when it is idle. |
| `The printer changed since you confirmed. Ask for a new confirmation.` | Review the new summary and confirm again. |
| `This confirmation is no longer available. Ask for a new confirmation.` | Challenges last 60 seconds and work once. Dispatch again for a new one. |
| `This action needs confirmation in SolidCraft (or --yes on the command line).` | An API call lacked a confirmation. Request a challenge first. |
| `Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically.` | See [When something fails](#5-when-something-fails). Read the `prepared` job, check the printer, then `queue remove`. |
| `This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer. Set the target to the printer it was added for, or add the other printer's own file with that printer.` | Queue it for that printer. To print it on others, export it from a printer preset that writes the model as a `printer_model` comment, then add it again. |
| `This file was added for a printer that is no longer in the configuration, so Print cannot tell which printers are of the same kind. Remove this entry and add the file again for a configured printer.` | Remove the entry, then add the file with a printer that is still in the configuration. |
| `This file is already sliced, so slicer presets do not apply to it. Leave out the printer, print, and filament profiles, or choose a .3mf or .stl model.` | Add the file without profiles, or add the model and let Print slice it. |
| `This job is already queued.` | Each prepared job can be queued once. |
| `The queue is full. Remove entries first.` | The queue holds 5,000 entries. |
| `The queue has no room for all of these copies. Remove entries or ask for fewer copies.` | Nothing was added. The queue holds 5,000 entries; make room or lower `--copies`. |
| `The server has too little storage for these copies. Free space, then add them again.` | Nothing was added. Free disk space in the data folder, then run `queue add` again. |
| `Every copy left in the queue may have been started. Read its tracked job, then remove it by its id alone.` | Reconcile each copy as under [When something fails](#5-when-something-fails), then `queue remove` it without `--unstarted-copies`. |
| `Queue entry not found. List the queue again.` | Run `queue list` for current ids. |
| `Queue matching timed out. Read printer status and try proposals again.` | A printer was slow to answer. Run `queue proposals` again. |
| `Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.` | Read fresh status, look at the printer, then request a new confirmation and confirm again. If it still will not take Stop, use the printer’s own control. See [Stopping](#stopping) and [Stop: read this first](print.md#stop-read-this-first). |
| `This printer does not support this action. Choose a supported control.` | Check the printer's `controls`. |
| `Another Dutchman Print service is using this data folder. Stop it first, or use another --data-dir. If you cannot find its window, look for dutchman-print in Task Manager (Windows) or Activity Monitor (macOS), or run pgrep dutchman-print (Linux). Wait until no print is running: without it, Print cannot stop a printer.` | Stop the other server, or give this one its own `--data-dir`. A `serve.lock` file left by a crash blocks nothing; leave it in place. |
| `Printer host was not found. Check the configured hostname and name resolution.` | Check the hostname in the config and that this computer can resolve it. |
| `Printer connection was refused. Check its port and enable the printer API.` | Check the configured port and turn on the printer API. |
| `Printer reply timed out. Check connectivity and the printer API.` | Check power, network access, and the printer API before reading status again. |
| `Printer returned invalid JSON. Check the API URL; an HTML login page is not a printer API.` | Set the printer API URL rather than a web login page. |
| `Reply is missing required printer telemetry. Check the configured printer kind and API URL.` | Check that the configured kind and API URL match the printer. |
| `Printer authentication failed. Check its configured credentials.` | Update the printer credentials in the private config. |
| `Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname.` | Install a current certificate trusted by this computer for the configured hostname. |
| `Cannot connect to proxy. Check proxy availability and configuration.` | Check the configured proxy address and that the proxy is available. |
| `Proxy requires authentication. Check proxy credentials.` | Update the proxy credentials in the private config. |
| `Proxy refused the tunnel. Check proxy access rules.` | Ask the proxy administrator to allow the printer connection. |
| `Proxy cannot reach the printer. Check printer availability.` | Check that the printer is reachable from the proxy. |
| `Cannot verify proxy TLS. Install a trusted proxy certificate and check the proxy hostname.` | Install a trusted proxy certificate for the configured proxy hostname. |
| `Print could not save its state, so nothing was sent to the printer. Check the private data folder and its free space.` | Free disk space and check data folder permissions, then review fresh status before confirming again. |
| `<action> was sent. Cannot keep the job files. Check the private data folder and the printer's status.` | Check the printer before any further action; free disk space and check data folder permissions; never retry Start automatically. |
| `Cannot write print history. Check the private data folder; printer actions are unaffected.` | Free disk space and check data folder permissions; Stop remains available. |
| `Another CLI command is using simulated jobs. Wait for it to finish.` | Run the command again when the other one has finished. A `.lock` file left by a crash blocks nothing. |

## Printer care

Use `care add --printer P --name "Inspect belts" --days 30` to keep advisory
reminders for one printer. Hours (`--hours`) and estimated filament grams (`--grams`)
can be combined with days; the first interval reached makes a task due. New tasks
begin counting when added. Run `care list --due`, perform care safely according to
that printer's manual, then `care done ID --note "Checked cold"`. `care log --printer P`
shows completed care, and `care remove ID` removes an unwanted reminder. Every care
command supports `--json`. `care suggest --printer P` only prints ready commands
for general habits; it is not a maker's instruction and adds no tasks.

Printer JSON includes `care_due`; `printers` shows a care line and a ready job's
review includes one reminder. Care never refuses, changes, starts, or retries a
print. Stop and Cancel remain available while care storage is busy or broken.
Known hours come from done, stopped, cancelled, and failed history records;
unresolved hours and unknown filament use remain separate. Filament counts only
estimated grams of done jobs. The private store preserves running totals across
history rotation and restart, with a separate lock for CLI and service writers.
It shares the service's `--data-dir`, not the config file's folder.

A damaged store is put aside with a warning; the service and history continue.
Review the `care.damaged-*.json` copy and recreate tasks. Older rotated history and
records lost during a prolonged storage failure cannot be recovered. Read
[Printer care](print.md#printer-care) for intervals, limits, clocks, and counting
uncertainty, and the [API reference](print-api.md#printer-care) for routes.


## Numbers about your farm

Use the same `--data-dir` as the service:

```sh
dutchman-print --data-dir ./farm-data stats
dutchman-print --data-dir ./farm-data stats --by material --json
dutchman-print --data-dir ./farm-data stats --by file --csv
dutchman-print --data-dir ./farm-data stats --week
```

The weekly text is ready to include in mail or a post. It gives counts, separate unknown outcomes,
recorded hours, estimated weight and coverage, busy time, frequent recorded failure/Stop reasons,
files with different outcomes across printers, and 14-day success-rate changes with their counts.
It reports observations, with no diagnosis. Basenames do not establish equal file contents.
All calendar boundaries are UTC. Lifetime counts survive normal history rotation, but date-filtered
views and diagnostic comparisons cover only the retained 10,000 history records. A damaged archive
is preserved and the report says that older totals are incomplete. See [Statistics](print.md#statistics)
for denominators, limits, missing data and median estimate advice.

For monitoring, opt in with:

```text
[server]
metrics = true
```

Scrape `/metrics` with the same access settings as the API. It contains no filenames or backend
addresses, and collecting numbers never starts, cancels, or retries a print. Keep the private data
folder backed up if you need lifetime numbers.

For private event destinations and the confirmed test command, see
[Messages on your phone](print.md#messages-on-your-phone).

## When will it be done?

Run `dutchman-print queue plan --clear-minutes 10` to see each waiting job's
printer, estimated start and finish, and each printer's next free time.
For example, six ten-minute jobs on three idle matching printers take two rounds:
all six finish about thirty minutes from now, including ten minutes to clear beds.
Use `queue plan --suggest` to compare a filament-grouped, longest-first order.
The output includes saved minutes and filament changes and the exact queue move
commands; it does not execute them. Unknown estimates stay unknown.
`--away 22:00-07:00` prevents new starts during those server-local hours; running
prints may finish then. This is a forecast, not unattended dispatch.

## What does a print cost?

Filament cost is its weight in kilograms times its price per kilogram. Power
cost is print time in hours times average watts divided by one thousand,
times the price per kilowatt-hour. Machine wear is print time in hours times
the machine's hourly price. The failed-print allowance is the sum of those
known parts times the configured failed share. Add the allowance to the parts
for the total. Missing measurements or prices are named, rather than guessed.

The cost calculator uses currency millionths and checked integer arithmetic.
`check PRINTER --prepare FILE --json` exposes its estimate when `[cost]` is
configured. Monthly farm accounting, stored historical prices, and quotes
are not supported yet.
## Projects

Use a project for an assembly that needs several different parts, materials, and copies.
The project prepares ordinary queue entries; every Start still needs the usual review,
fresh confirmation and bed-clear acknowledgement.

For example, put `bracket.3mf` and `cover.3mf` in a folder and write `project.toml` beside them:

```text
name = "Workbench camera"
[[parts]]
file = "bracket.3mf"
count = 4
material = "PETG"
printer = "any"
note = "Try one before making the other three."
[parts.options]
filament_profile = "My PETG"
[[parts]]
file = "cover.3mf"
count = 2
material = "PLA"
printer = "workbench"
[parts.options]
filament_profile = "My PLA"
```

Alternatively, `dutchman-print project new FOLDER` inventories a folder of models into a
new private project.toml. A sliced 3MF with several `Metadata/plate_N.gcode` entries produces
one part per plate. Edit materials, counts and printer choices before checking it.

The service reads project files only from one folder. Name it once in the service's config, as
`folder` under `[projects]`, restart the service, and keep your projects there; see
[Projects](print.md#projects).

```sh
dutchman-print project check project.toml
dutchman-print project add project.toml
dutchman-print project list
# Use the generated id from add:
dutchman-print project show ID
dutchman-print project queue ID --part 1 --count 1
dutchman-print queue proposals
# Review and dispatch the returned entry through the usual queue commands.
dutchman-print project show ID
# After the test piece fits, queue what remains:
dutchman-print project queue ID
```

If the first bracket finishes successfully, part 1 shows wanted 4, printed 1, missing 3.
A failed or stopped print leaves printed unchanged and makes that copy missing again.
A paused print is printing; an uncertain execution is unresolved and must not be replaced
until its outcome is established. Two projects using bracket.3mf have separate job IDs:
finishing one project's bracket cannot count toward the other.

If a bracket made elsewhere should count, run
`dutchman-print project mark ID 1 --printed 2`. This sets the total to 2; later distinct
successful project jobs still count. Counts and manual corrections survive a service restart.

If bracket.3mf changes, show reports its current hash and how many completed jobs used
other bytes. Review those old-version parts and the new model, then run
`dutchman-print project queue ID --part 1 --accept-hash HASH` with that exact current hash.
It approves only future copies; already prepared jobs keep their old bytes and hashes.
Start rechecks the original part too and refuses an old queued review after that part changes.
Cancel or remove the old queued job explicitly before queueing its replacement.
A missing model must be restored before queueing more copies. For a changed parts list,
add the revised manifest as a new project rather than editing imported state.

`dutchman-print project remove ID` hides a project but leaves queued entries and running
prints alone. Its saved accounting remains available by ID. Stop and Cancel stay available
even if the project file is damaged or a project read is slow. List reports a damaged record
without hiding valid projects. See the [project API](print-api.md#projects) for caps, partial
queue failures and the exact revision approval request.
## Back up and move a farm

Use [`backup create`, `backup check`, and `backup restore`](print.md#back-up) to save and
restore the queue, tracked jobs, history, safety records and staged print files. A backup
can be made while the service runs if the saved files stay unchanged during the copy;
otherwise stop the service and try again. Config inclusion is optional and removes
credentials. Keep external slicer profiles and service credentials separately. Restore
into a new or empty data folder, turn off the old service before moving, and check every
bed again. Restore sends no printer commands and never retries an uncertain Start.
## Watched folders

A watched folder adds exported files to the queue while `serve` runs. It never starts a
print. Anyone who can write to the folder can add jobs, but cannot start them. Restrict
write access to people you trust, and keep the service password private.

Create an export folder before adding it to the config. Use an absolute path separate
from the private data folder. Links in parent paths, such as `/home` on Fedora Atomic
or `/var` on macOS, are allowed. The export folder itself may be a link only when its
resolved location stays separate from the private data folder and its parents. The
service resolves the path at startup and after a missing folder returns, then opens
the resolved path without following links. Different paths to the same folder use
the same private record; list that folder only once. This complete example uses a demo
printer and contacts no printer; replace the export path with a folder on your computer.
On Windows, use a drive-qualified path such as `C:/PrintExports` instead:

```toml
[backend]
kind = "simulated"

[[printers]]
id = "demo"
name = "Demo printer"
model = "Example"

[[folders]]
path = "/home/operator/print-exports"
printer = "demo"
copies = 1
done = "move"
```

Check it with `dutchman-print --config config.toml config-check`, then run
`dutchman-print --config config.toml serve --data-dir /home/operator/print-data`.
Use the same private data folder after every restart. An export folder inside that folder,
or containing it, is refused. `config-check` uses `DUTCHMAN_PRINT_DATA` or the default data
folder; the running service also checks the actual `--data-dir`.

There are no watchers unless the config contains `[[folders]]`. At most eight folders can
be watched. `printer` is a configured printer id or `"any"`. With `"any"`, the first
configured printer that supports queue preparation supplies the initial preparation; the
usual queue compatibility checks still apply. Optional `printer_profile`, `print_profile`,
and `filament_profile` select slicer presets. Optional `copies` is 1 to 100. Leave profiles
out for already sliced files. Every copy still needs its own bed check and confirmed Start.

Save a 3MF, STL, G-code, or binary G-code file accepted by `queue add` into the folder.
The service looks about every three seconds. It waits for two looks with unchanged size
and modification time, then opens and checks the file. A file that changes while read
waits again. Reading runs separately from listing: a large file stays waiting while
bytes arrive, and other files can still be queued. A read with no progress for five
seconds stops accepting bytes when the disk responds; a blocked disk read never holds
up service shutdown. At most four reads per folder can be in progress, including blocked
reads. Exporting under a temporary name and renaming when complete gives the clearest
handoff: no size-and-time check can tell whether a paused copy will resume later.
Hidden names, names starting with `~`, `tmp`, or `temporary`, temporary extensions, links, and subfolders are
ignored. Names must be at most 196 bytes. Each look examines at most 4,096 directory
entries and accepts at most 256 files. A larger folder waits with a message asking you to
split it. Files are limited to the smaller of the upload limit and 200 MiB, and all normal
upload, preparation, queue, and storage limits still apply.

With `done = "move"` (the default), accepted files move into a `queued` subfolder with a
unique prefix so an earlier export is never overwritten. With `done = "keep"`, they stay
in place. A private record remembers the content hash and original name across restarts.
An unchanged file is not added twice, even if moving it fails or the service stops after
saving the queue but before moving it. If an interrupted import has no queue entry,
Print refuses it for review rather than guessing whether to add it again. Check the queue,
remove the export, let a successful look notice, then save a new copy if needed. A new copy saved after the previous one was moved
counts as a new request, even with the same name and contents. With `"keep"`, unchanged
contents with the same name stay deduplicated; remove the old export, allow a successful
look to notice it is gone, then save it again, or give the new copy a different name.
When a drive isn't mounted, its folder looks empty; Print notices that it is a different folder
and does not count your exports as removed.
Previously unseen contents count as a new export. Keep at most 1,024 retained records per folder;
older moved exports can leave the record, while exports still present are protected.

A file that is still open for export, a busy service, an unavailable preparation printer
list, or a full disk leaves the file waiting with its reason in `folders`. Temporary
failures retry after growing pauses from three seconds up to three minutes, without a
`.not-queued.txt` note. Waiting and retry delays are checked afresh after a restart.
An explicit busy queue response can retry the same prepared job; an uncertain queue save
still needs the recovery checks above.

A permanently refused file, such as a damaged or oversized export or a file refused by
the slicer, stays in place. Its reason is written beside it as
`<name>.not-queued.txt` and reported once in the service messages. The file is tried again
when its size or modification time changes. Folder problems are reported when they change
and when access returns. Folder listing and file reads have separate filesystem threads and cannot hold
up controls, other folders, or service shutdown. Damaged private inbox state stops imports
from that folder: restore a valid backup before importing again. Never delete its record
while old exports remain in place, since doing so removes duplicate protection.

Use `dutchman-print folders` or `dutchman-print folders --json` to read folder names, the
last successful look, waiting files, recent queued files, refusals, and folder problems.
The report survives restarts through the private records, except for waiting files and their reasons, which
are checked afresh. It cannot change anything. The HTTP route `GET /api/v1/folders` uses
folder numbers and names, without full paths. To print a queued export, follow the same
[bed check and dispatch](#3-check-the-bed-and-dispatch) steps as for any other queue entry.
## Inspect the finished parts

After a print ends, inspect the parts before judging the batch. Record a result with
`dutchman-print result JOB_ID good`, or use
`dutchman-print result JOB_ID bad --count 2 --reason warped` when two pieces were good.
A stopped print may still have usable pieces. A printer reporting done does not make
its parts good automatically.

Use `dutchman-print result list` for prints still waiting for inspection and
`dutchman-print result summary` for quality counts, including prints with no answer.
To correct an answer, record another result; `dutchman-print result show JOB_ID`
keeps the earlier answers visible. Results survive a service restart in their own private
journal, leave the printer's history outcome and bed checks alone, and appear alongside
the last history entries on the read-only farm page. The [result guide](print.md#judge-finished-parts)
explains piece counts, reasons, filters, login, unknowns and damaged-file recovery.
## Named helpers and wall screens

Use [Who may do what](print.md#who-may-do-what) to give a wall screen `view` access,
helpers `queue` access, and operators `operate` access. Limit entries to the printers
those people may see. A queue helper can prepare work and end a print with Stop or Cancel,
but cannot review or send Start, dispatch a queue entry, or clear a bed.

A view screen can end a print only when `[server].view_may_stop = true`. Enable this for
a supervised screen near the printers when reaching Stop quickly matters. It still needs
a fresh confirmation; this does not make a screen an emergency-stop circuit. Unattended
screens should keep the default `false`. Password changes take effect after service restart.
History can show the login that acted with `dutchman-print history --who helper --json`.
