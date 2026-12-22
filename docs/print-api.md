# Print job API version 1

This is an open HTTP protocol for preparing 3MF print jobs and controlling their execution.
Any server can implement it; it does not require Dutchman or a particular printer backend.
SolidCraft's host and standalone clients can use the same protocol. All paths below are
relative to the server's base URL. JSON uses UTF-8 and `Content-Type: application/json`.

This unreleased v1 contract requires server-issued confirmations.
Version 1 routes begin with `/api/v1`. Within v1, fields may only be added; new request fields must be optional.
Existing fields, types, meanings, and routes remain compatible. Clients ignore unknown
response fields. Breaking changes require a new path version such as `/api/v2`.

## Routes

| Method and path | Request | Success |
|---|---|---|
| `GET /healthz` | No body | 200, `{"service":"dutchman-print","api":1}` for Dutchman Print; optional `last_save_failed_at` (Unix seconds) after a failed state save |
| `GET /api/v1/history` | Optional `printer`, `outcome`, `since`, `limit`, and `format` (`json` or `csv`) query fields | 200, array of history records, newest first; `text/csv` with `format=csv` |
| `GET /api/v1/history/summary` | Optional `printer` and `since` query fields | 200, per-printer and total job counts, rates, and print times |
| `GET /api/v1/printers` | No body | 200, array of printer objects |
| `GET /api/v1/printers/{id}/check` | No body | 200, read-only checklist report, described below |
| `POST /api/v1/jobs` | Raw 3MF or multipart, described below | 201, prepared job object |
| `GET /api/v1/jobs/{id}` | No body | 200, current job object |
| `GET /api/v1/jobs/{id}/preview.png` | No body | 200, `image/png`, or 404 when unavailable |
| `POST /api/v1/confirmations` | Action, printer, optional job JSON | 201, confirmation challenge |
| `POST /api/v1/jobs/{id}/start` | Confirmation id in JSON or query; confirmation header | 200, resulting job object |
| `POST /api/v1/jobs/{id}/cancel` | Confirmation id in JSON or query; confirmation header | 200, resulting job object |
| `POST /api/v1/printers/{id}/stop` | Confirmation id in JSON or query; confirmation header | 200, fresh printer object |
| `POST /api/v1/printers/{id}/pause` | Confirmation id in JSON or query; confirmation header | 200, resulting active job object |
| `POST /api/v1/printers/{id}/resume` | Confirmation id in JSON or query; confirmation header | 200, resulting active job object |
| `POST /api/v1/printers/{id}/clear` | Confirmation id in JSON or query; confirmation header | 204, bed clearance acknowledged |

IDs are opaque strings returned by the server; clients encode them as URL path segments.
Health responses contain required `service` (string identifying the implementation) and
`api` (integer, 1). Health is public and does not require authentication.
After a failed or timed-out state save, health and each printer report include
`last_save_failed_at`, a nonnegative 64-bit integer containing the most recent failure
time in Unix seconds. It is omitted before any failure and clears after the next successful
state save or service restart. Check the private data folder's free space and write access.
The diagnostic does not change the health response's HTTP 200 status or printer controls.
For example, `GET /healthz` after a failed save returns:

<!-- failed-save-health-example -->
```json
{"service":"dutchman-print","api":1,"last_save_failed_at":1700000000}
```

The CLI `status --server URL --json` retains this field; text output displays the
failure time and private storage guidance (see the guide's Save limits section).

Servers may require HTTP Basic authentication on all other routes. A 401 response includes
`WWW-Authenticate: Basic realm="Dutchman Print", charset="UTF-8"`. Use HTTPS when authentication crosses an untrusted network.
Responses use `Cache-Control: no-store`. Browser cross-origin reads are not enabled.
For POST and DELETE requests, cross-site `Sec-Fetch-Site` is refused; an `Origin` must match the
request Host, including port, or an explicitly configured public origin. Requests without
these browser headers are allowed.

GET routes also accept HEAD (without a response body). HEAD `/healthz` passes through
authentication and initialization; only GET `/healthz` bypasses them. Unsupported methods
return 405 with `Allow`; unknown paths return 404 after the same guards.

## Prepare a job

SolidCraft's host sends the 3MF itself as the body, with `Content-Type: model/3mf` or
`application/vnd.ms-package.3dmanufacturing-3dmodel+xml`. Fields are URL-encoded query
parameters, for example:

```http
POST /api/v1/jobs?printer=workbench&name=Bracket&print_profile=Fine HTTP/1.1
Content-Type: model/3mf

<3MF bytes>
```

Scripts may instead send `multipart/form-data` with exactly one `file` part whose filename
ends in `.3mf`, and the following text parts. Multipart fields come from the body, not the
query string. Long uploaded filenames are sanitized and shortened as display metadata,
preserving the `.3mf` ending; stored inputs use companion-built paths. An explicit
`name` remains limited to 256 bytes of plain text.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `printer` | string | Yes | Printer ID from the printer list |
| `name` | string | No | Display name; defaults to the uploaded filename for multipart, `input.3mf` for raw bodies |
| `printer_profile` | string | No | Backend printer profile name |
| `print_profile` | string | No | Backend print profile name |
| `filament_profile` | string | No | Backend filament profile name |

Each supplied field is nonempty plain UTF-8 text, at most 256 bytes, with no control
characters. Duplicate and unknown fields are refused with 400. Preparing a job never starts
printing and requires no confirmation header. The response arrives after preparation and
has state `ready`. Slicing and profile interpretation belong to the backend.

Both upload forms have the same size and 3MF validation limits. A 3MF must be a readable
zip with a regular `3D/*.model` part. Servers bound entry counts and actual expanded bytes
and refuse paths outside the extraction folder. Dutchman Print defaults to 200 MiB of
uploaded file bytes, 5,000 zip entries, and 2 GiB expanded bytes. Unsupported media types
return 415 with a message naming the accepted forms. Uploads are streamed to private job
storage and removed on failure.

## Printer JSON

```json
[{"id":"workbench","name":"Workbench","model":"Example printer","state":"idle","controls":["start","pause","resume","cancel","stop","clear"]}]
```

| Field | Type | Presence |
|---|---|---|
| `id` | string | Required |
| `name` | string | Required |
| `model` | string | Required |
| `controls` | array of strings | Required; supported machine actions in this configuration |
| `state` | string | Required: `idle`, `printing`, `paused`, `attention`, `busy`, `error`, or `offline` |
| `job_id` | string | Optional; active job ID, the live file path for Duet, the queued job id for Repetier-Server, or the `TaskId` for Elegoo SDCP |
| `job_name` | string | Optional; active job name |
| `job_path` | string | Optional; backend relative live file path, currently OctoPrint |
| `progress` | number | Optional; fraction from 0 to 1 |
| `seconds_left` | nonnegative integer | Optional |
| `nozzle_temperature` | number | Optional; degrees Celsius |
| `bed_temperature` | number | Optional; degrees Celsius |
| `detail` | string | Optional; original printer state or a safe availability reason |
| `last_save_failed_at` | nonnegative integer | Optional; service state save failure time in Unix seconds, also reported by `GET /healthz`. Omitted after the next successful state save or restart; no paths or error details are exposed. Does not change printer state, controls, or health HTTP status. |
| `needs_clearing` | boolean | Optional; true when an operator must check and acknowledge the bed |
| `needs_clearing_reason` | string | Optional plain-language reason and next step after Stop, Cancel of a started job, or service restart. Cleared after bed acknowledgement; clients must not parse its wording. The CLI printer listing displays this reason as plain text when a bed check is needed. |

Unavailable optional fields are omitted. An empty fleet is `[]`.

### Controls

`controls` lists supported actions independently of the printer's current state: `start`,
`pause`, `resume`, `cancel`, `stop`, and `clear`. `stop` means printer-level Stop of any live
job, including external work; `cancel` acts on a tracked job. `clear` is listed wherever
`start` is. Clients use this list to choose which controls to show, then use fresh state and
confirmation challenges to determine what is possible now. Unsupported actions return 409
from both confirmations and action routes, before reading printer status.

`POST /api/v1/printers/{id}/pause` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/printers/{id}/resume` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/printers/{id}/stop` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/printers/{id}/clear` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).

Simulated, PrusaLink, OctoPrint, and Duet printers list all six. Moonraker and Snapmaker U1
list all six with `resume_commissioned = true`, otherwise they omit `resume`. Bambu lists all
six only with `lan_control = true`, otherwise `[]`. Repetier-Server lists
`["start", "cancel", "clear"]`. Elegoo resin lists `["stop"]`: Print can monitor it and
send Stop. Pause, Resume, Start and Cancel are refused with `"sent": false`, before
contacting the printer. Centauri, Snapmaker 2.0, J1,
and Artisan list `[]`. Readiness and reviewed tooling still apply.

A remote bed-clear acknowledgement exists only in the running process. While it is held,
the server polls that printer every 5 seconds (`--clearance-interval-seconds`, 2–30).
It is withdrawn on any non-idle or unknown state, failed read, observation gap longer than
twice that interval, reconnect following unavailable telemetry, job identity or finished-job
signal change, or expiry after 15 minutes (`--clearance-expiry-minutes`, 1–120). A Start
attempt consumes it when sending is possible, including [uncertain](print.md#words-used-here) failures. An explicit
[`sent: false`](#how-the-service-knows-nothing-was-sent) refusal preserves an otherwise fresh acknowledgement and adds no history start time. Bed-clear polling stops when no remote
acknowledgement is held; separate history polling continues for tracked jobs. Activity entirely between polls with no identity or terminal signal
change cannot be detected; clearance is not proof that no physical activity occurred.
PrusaLink `READY` normally substitutes for a remote bed-clear acknowledgement; `IDLE`
still requires one. After Stop, Cancel of a started job, or service restart, check and
acknowledge the bed again even in `READY`. Restarting never restores remote clearance.

`attention` means the printer is waiting for a person; `detail` explains why when known.
`busy` means a non-print operation is running. PrusaLink ATTENTION and BUSY map to these
states, and Bambu PAUSE with an HMS alert maps to attention. Pause requires printing;
resume requires paused. Start, clear, and resume are refused in attention and busy.
Cancel remains available for a matching tracked execution in attention.

Start and resume require fresh telemetry. Missing, stale, contradictory, or unknown
readiness blocks movement. The shared refusal is `The printer is busy or its readiness is unknown. Check printer status before starting.`
Prepared file changes return `Prepared file changed. Prepare and review the job again.`
Backend-specific connection and readiness problems retain their own explanation.
For PrusaLink, OctoPrint, Moonraker, Duet and Repetier controls, connection refusal,
DNS failure or TLS handshake failure adds [`sent: false`](#how-the-service-knows-nothing-was-sent) only when opening the control
request before any command in that action was written. Status and upload connection
failures retain their existing classification; a failed follow-up read stays uncertain.
The simulated `pause_uncertain = true` scenario exercises an uncertain pause error
without [`sent: false`](#how-the-service-knows-nothing-was-sent); fresh status reports printing and confirmed Stop remains available.
Commands with uncertain results require status reconciliation; clients must never repeat
Start automatically. A cancellation requested while Start is pending remains pending until
the same live job is cancelled and fresh telemetry confirms the outcome.

OctoPrint uses the same routes, confirmation header, reviewed-byte checks, and bed-clear
policy. Clearance is held only by the running server; clear and start use separate challenges.
Polling reads the recursive OctoPrint file list: a newer `prints.last.date` on any file,
or an observed job/state change, withdraws clearance even after a return to idle.
Its `detail` retains a known connection state or a safe availability reason;
authentication failure is separate from machine failure. A reachable host with a disconnected
serial printer is `offline`; `Offline after error` is `error`. Summary states prefer
printer flags over display text. Starting, Resuming, SD printing, Pausing, Cancelling, and
Finishing map to `printing`; Finishing alone cannot establish completion. Connection/detection
and file-transfer phases map to `busy`, with the phase in `detail`.
Unknown or contradictory readiness blocks start/resume.
OctoPrint checks the sliced G-code's `nozzle_diameter` against the selected printer profile's
`extruder.nozzleDiameter` during preparation, challenge review, and before upload. Missing or
ambiguous diameters block the action; a mismatch names both values, with no override. This
checks the configured profile and cannot establish which physical nozzle is installed.
A failed or uncertain upload or failed stored-file validation triggers `DELETE` on the staged
remote file before returning an error; Start is never sent. Unconfirmed cleanup requires
inspection and removal in OctoPrint before preparing again.
For OctoPrint, optional `job_id` identifies the selected file as `origin/name`, not an
execution identifier. Pause/resume/cancel require that file still be live and match the
companion's attempted start. External reprints of the exact staged file are indistinguishable;
avoid external control of those files. Idle status alone never completes a tracked job.
A newer file print-history result after observed activity establishes `done` or `failed`;
an unsuccessful result after companion cancellation establishes `cancelled`. Missing history
leaves the outcome [unresolved](print.md#words-used-here). History timestamps are read as finite `f64` Unix seconds,
including fractions, and must be strictly newer than the pre-start value.
After an accepted command, the request waits for matching telemetry for up to 25 seconds
for start/cancel or 10 seconds for pause/resume. Pending is announced on stderr during this
wait. Expiry returns the existing 409 error with an unconfirmed pending outcome; clients
must read status before another action. The command is sent once, with no automatic retry.
Physical firmware, material, tooling, and plate changes not
reported by OctoPrint require operator review before confirmation. See the
[OctoPrint configuration and checks](print.md#octoprint).

Moonraker (Klipper) uses the same routes, server-issued challenges, reviewed-byte checks,
and bed-clear policy. The running server holds clearance and polls the latest history entry.
Status objects come from a lazy authenticated WebSocket subscription, with a fresh baseline
on every connection and merged field updates. Cached status requires a live socket and
an incoming message within 30 seconds. Until a baseline arrives or after socket loss,
status reads use the existing HTTP query; Klippy disconnect/shutdown notifications block
readiness until a new baseline. History and file identity checks and all commands remain
HTTP operations. Reconnect never resends a command. No v1 fields change.
A changed execution ID or fractional start timestamp, or an observed `print_stats` state or
filename change, withdraws clearance. Timestamps are finite floating-point Unix seconds and
retain fractions. Jobs are checkpointed after changes, including reconciled outcomes.
The sliced G-code's `nozzle_diameter` must match Klipper's
`configfile.settings.extruder.nozzle_diameter` during preparation, challenge review, and
before upload. Unknown or ambiguous values are refused; mismatches name both values, with
no override. This checks configuration rather than physical nozzle identity.
Failed or uncertain uploads and failed stored-file validation delete the staged remote
file before returning an error and never send Start. Unconfirmed cleanup requires inspection
and removal in Moonraker before preparing again.
Accepted commands poll once sent for up to 25 seconds for start/cancel and 10 seconds for
pause/resume. Pending is announced on stderr; expiry returns 409 with an unconfirmed outcome
and requires fresh status. Commands are never resent by this wait.
Its `detail` contains a known `print_stats` state or a safe Klippy readiness explanation;
Klippy startup reports busy and disconnected Klippy reports offline; shutdown, unknown, and contradictory states
block actions. Raw backend messages are not returned. `job_id`, when available, is the
Moonraker history execution ID linked by file metadata; it may identify the last terminal
job while the printer is idle. Progress is a fraction and live `seconds_left` is omitted.
Start stages text G-code with automatic printing disabled, verifies metadata, then starts
once. A lost reply requires reconciliation and never causes an automatic retry. Controls
require the same tracked filename and live execution ID. Resume additionally requires
commissioned behaviour and unchanged machine configuration. Completed, cancelled, and
failed executions remain distinct; idle alone cannot establish completion. See
[Moonraker configuration and checks](print.md#moonraker-klipper).

Moonraker status polls, including Snapmaker U1 polls, do not hold up Stop while
waiting for metadata or history. Stop uses a separate HTTP connection with bounded
status reads, still checks the live execution, and never repeats the cancel command
automatically.

Snapmaker U1 (`kind = "snapmaker-u1"`) is a Moonraker printer and behaves exactly as above,
except for its toolheads. The printer's tools are `configfile.settings` `extruder`,
`extruder1`, and so on, each with a `nozzle_diameter`, and the active `toolhead.extruder`
must be one of them. Loaded material per tool is not reported, so a job must select exactly
one installed tool with `T<n>`; jobs selecting no tool, several tools (named in the error),
an absent tool, or `ACTIVATE_EXTRUDER` are refused during preparation, challenge review, and
before upload. The sliced `nozzle_diameter` for that tool must match the tool's configured
value; a mismatch names the tool and both values, with no override. `nozzle_temperature`
is the active tool's. See [Snapmaker U1 configuration and checks](print.md#snapmaker-u1).

Duet (RepRapFirmware standalone) uses the same routes, server-issued challenges,
reviewed-byte checks, and bed-clear policy. Status comes from the `rr_model` object model:
`idle` is idle; `processing`, `pausing`, `resuming`, `cancelling`, and `changingTool` are
printing; `paused` is paused; `busy`, `starting`, `updating`, and `simulating` are busy;
`halted` is error; `off` and `disconnected` are offline. Other values report error and block
Start. `detail` holds the known `state.status`. `job_id` is the live file path (for example
`0:/gcodes/part.gcode`) and `job_name` its file name; there is no separate execution ID.
`progress` is file position divided by file size, a byte fraction rather than elapsed time,
and `seconds_left` is `job.timesLeft.file` when reported. Temperatures use the current tool's
heater and the configured bed heater. Polling withdraws clearance when the status, the live
file, or the last processed file changes.
The object model has no nozzle diameter, so the sliced `nozzle_diameter` must match the
printer's configured `nozzle_diameter` during preparation, challenge review, and before
upload; a missing value is refused. Start uploads a uniquely named file with a CRC-32, checks
`err` and the listed size, deletes failed or uncertain uploads before returning an error, saves
the attempt, and sends `M32` once. Pause (`M25`), resume (`M24`), and cancel require the live
file this companion started. Cancel and Stop send `M0`, which cancels only a paused job, so a
running job is first paused with `M25` and that pause confirmed for up to 10 seconds; an
unconfirmed pause does not send `M0`. Waits otherwise match Moonraker. Login uses `rr_connect`
with a session key; an expired session is renewed, but G-code refused with 401 is not resent.
Standalone firmware does not report how a file ended: a companion cancellation yields
`cancelled`, a halt `failed`, and other endings `ended`. See
[Duet configuration and checks](print.md#duet-reprapfirmware-standalone).

Duet with SBC (`kind = "duet-sbc"`, Duet Software Framework) uses the same API fields,
confirmation challenges, readiness checks, configured nozzle check, file identity,
`ended` outcome, waits, pause-before-`M0` rule, and cleanup as standalone Duet.
Its transport reads the full shared object model from `GET /machine/model`, stages with
`PUT /machine/file/{path}` (201), verifies directory and parsed file-info sizes, and
sends raw text G-code once with `POST /machine/code?async=true`. Nonempty G-code replies are treated
as uncertain; status must reconcile the outcome. Cleanup uses `DELETE /machine/file/{path}`
and confirms absence in the directory. Authentication uses `GET /machine/connect` with
an optional password and the returned `X-Session-Key`; 403 renews reads and refused uploads
once but never resends G-code. Release attempts `GET /machine/disconnect` while a runtime
is available. No new v1 fields are required. See the
[SBC configuration](print.md#duet-with-sbc-duet-software-framework) and
[vendor REST documentation](https://github.com/Duet3D/DuetSoftwareFramework/wiki/REST-API).

Repetier-Server (`kind = "repetier"`) uses the same routes, server-issued challenges,
reviewed-byte checks, and bed-clear policy. Each entry names one printer on the server by
`slug`, and the API key is sent only as the `x-api-key` header. Status comes from the
`listPrinter` entry with that slug: `online` 0 is `offline` (`detail` `deactivated` when
`active` is false, otherwise `offline`); `online` 1 with `active` true is `idle` while `job`
is `none` (`detail` `online, no job`) and `printing` while `job` names a job (`detail`
`online, job active`); any other combination, or no entry with the slug, is `error` with
the raw values in `detail` and blocks Start. No `paused` state is ever reported, because the
server reports none. `job_name` is the live `job` value and `job_id` the id of the one queued
`listJobs` entry with that name. `progress` and `seconds_left` are omitted: the manual gives
no units for its job times. Temperatures are the active extruder's and the heated bed's
`tempRead` from `stateList`. Polling withdraws clearance when the state, live job name, or
its id changes. The server reports no nozzle diameter, so the sliced `nozzle_diameter` must
match the printer's configured `nozzle_diameter` during preparation, challenge review, and
before upload; a missing value is refused. Only a one-extruder printer configuration is
accepted. Start checks free space with `canUploadGCodeWithSize`, uploads a uniquely named
model, requires exactly one listed model of that name with the reviewed size, removes failed
or uncertain uploads with `removeModel` before returning an error, saves the attempt, sends
`copyModel` with `autostart` false once, and sends `startJob` once for the queued job; a lost
reply is reconciled from status and never resent. Pause and resume challenges and routes are
refused: the manual documents no pause and the server reports no paused state. Cancel sends
`stopJob` once and only while the live job is the one this companion started;
`stopJob` names no job, so printer-level Stop is refused. Use Cancel for tracked work.
A queued job that never ran is cancelled with `removeJob`. Waits match Moonraker. Job endings are not reported over this
interface: a companion cancellation yields `cancelled` and other endings `ended`. See
[Repetier-Server configuration and checks](print.md#repetier-server).

Elegoo SDCP (`kind = "elegoo-sdcp"`) printers report status only through the printer routes;
preparation and Start are refused for both profiles, so they never have tracked jobs. Status
needs a fresh report on the current WebSocket connection: until one arrives, and for 30
seconds after the last, the printer is `offline`, and every action is refused. `profile =
"resin"` maps `CurrentStatus` and `PrintInfo.Status` as in the vendor specification: an active
print activity is `printing` (substate 6 is `paused`) even when the substate still holds
STOPPED or COMPLETED; transfers, exposure tests, and self-tests are `busy`; idle with
substate 0, 8, or 9 is `idle`; a nonzero `ErrorNumber`, a contradictory, or an unknown value is
`error`. `profile = "centauri"` maps `PrintInfo.Status` 0 to `idle`; 5, 8, 9, 13, and 20 to
`printing`; 10 to `paused`; and anything else to `error` with the raw code in `detail`.
`detail` starts with the vendor state name. `job_id` is `TaskId` and `job_name` `Filename`.
`progress` is the layer fraction while printing or paused. Resin `seconds_left` comes from
millisecond ticks; Centauri omits it. Resin UV LED and enclosure temperatures appear only in
`detail`; Centauri reports nozzle and bed temperatures. Centauri is monitoring only: every
challenge and every action route are refused, and no command is sent. Resin
supports printer Stop only; `pause` and `resume` challenges and routes are refused, because
they act on and return a tracked job, and Print never starts resin jobs. See
[Elegoo (SDCP)](print.md#elegoo-sdcp).

Snapmaker 2.0 (`kind = "snapmaker-2"`) and Snapmaker J1 and Artisan (`kind = "snapmaker-j1"`)
printers are monitoring only and report status only through the printer routes. Preparation,
every confirmation challenge, and every action route are refused with a
message that Snapmaker has not published the control contract, and nothing beyond the
documented status requests is sent; they never have tracked jobs and never report
`printing`, `paused`, `job_id`, `job_name`, `progress`, `seconds_left`, or temperatures. A
Snapmaker 2.0 is `offline` until its connection is approved on the touchscreen, and again if
approval does not arrive within 60 seconds or the printer stops accepting the connection;
`detail` then says to approve on the touchscreen and read status again. Once connected, its
`status` value `IDLE` is `idle`; any other value is `error`, with the value (sanitised, at
most 32 characters) first in `detail`; a `headType` that names a laser or CNC head turns
`idle` into `attention`. The connection token is never part of any response. A J1 or Artisan
is `busy` while a printing module (ID 0 or 13) is installed, because the vendor has not
published its print state, and `attention` otherwise, since the machine is not a printer
right now; `detail` names the modules and firmware versions. A module-info reply with a
nonzero result, or one that cannot be read, is `error`. Both kinds are `offline` without a
reply in the last 30 seconds. See
[Snapmaker 2.0 and J1/Artisan](print.md#snapmaker-20-and-j1artisan).

Stop, and Cancel of a job that started, invalidate bed clearance for the whole printer,
including sensor-ready beds. Pending operations block proposals, Start and Clear. After completion or failure,
read fresh status and acknowledge the bed again, unless the action explicitly reports
that nothing was sent. Restored prepared jobs require a
new acknowledgement. After saving its safety state, Start checks again whether Stop has intervened.
Stop and Cancel dispatch before waiting for a pending Start safety checkpoint;
pending history saves do not delay dispatch. If either control arrives during
the checkpoint, that Start is refused before reaching the backend.

Direct Start and queue dispatch share one Start lock per printer, held through outcome
reconciliation; waiting starts repeat readiness, review, and bed-clear checks against fresh
status. Stop and Cancel never wait on this lock.

Printer commands are serialized separately for each printer. Uploads and command outcome
waits on one printer do not block another printer's status, confirmation review, or Stop.
Stop uses a separate command lock and can overtake its own printer's pending Start,
pause, or resume reply as well as its outcome wait;
the earlier request reconciles to the confirmed cancellation without resending a command.
A job cancelled during its upload or before the printer reports it live is cancelled as soon as it can be.
PrusaLink authentication and idle connection cache locks do not span network waits;
a pending upload or status reply leaves another connection available for Stop or Cancel.
Elegoo uses one WebSocket; writes are bounded to two seconds and command send receipts to five.
A stalled write closes that connection. An unsent queued Stop can use the replacement
connection within its original receipt deadline after fresh status confirms the same
mainboard, task and filename. While an unsent Stop is waiting, reconnects wait only 0.1 seconds instead of the usual backoff and request status at once; slow connection or status replies can still exhaust the original deadline. Expired queued commands are discarded.
An uncertain send is never retried; read fresh status before another action.
Start attempts are durably recorded before sending Start. Late status results cannot
replace a newer cancellation or restore a forgotten job.

## Read-only checklist

`GET /api/v1/printers/{id}/check` reads one printer's status twice and returns the report that
[`check --json`](print.md#read-only-checklist-command) prints. It only reads status: no
confirmation, upload, or machine action, and it does not consume or grant bed clearance. It may
be called while a job runs. Authentication and origin rules are those of the other GET routes.
The route takes no preparation file, so `estimate_present` and `estimate` are always null.

```json
{"printer":"workbench","budget_ms":4000,"reads":[{"step":1,"elapsed_ms":12,"within_budget":true,"status":{"id":"workbench","name":"Workbench","model":"Example printer","state":"idle","controls":["start","pause","resume","cancel","stop","clear"]}},{"step":2,"elapsed_ms":9,"within_budget":true,"status":{"id":"workbench","name":"Workbench","model":"Example printer","state":"idle","controls":["start","pause","resume","cancel","stop","clear"]}}],"stable_state":true,"estimate_present":null,"estimate":null}
```

| Field | Type | Meaning |
|---|---|---|
| `printer` | string | Printer ID that was checked |
| `budget_ms` | integer | Performance target for each read, 4000 ms; the timeout is 15 seconds |
| `reads` | array | Two reads, in order |
| `reads[].step` | integer | 1 or 2 |
| `reads[].elapsed_ms` | integer | Time the read took |
| `reads[].within_budget` | boolean | Whether `elapsed_ms` is at most `budget_ms` |
| `reads[].status` | object | [Printer object](#printer-json) without `job_id`, `job_name`, or `job_path`; `needs_clearing`, when present, is the backend's own flag, not the server's bed clearance |
| `stable_state` | boolean | Whether both reads have the same `state` and `detail` |
| `estimate_present` | null | Set only by the command line's `--prepare` |
| `estimate` | null | Set only by the command line's `--prepare` |

A slow or changing printer is reported in these fields with status 200. An unknown printer is
404. Each read is limited to 15 seconds, so a request's reads take at most 30 seconds; a read
that reaches its limit, or a backend that cannot report status, is 503. Backends that can
describe an unreachable printer return 200 with `state` `offline`.

## Job JSON and states

```json
{"id":"example-job","printer":"workbench","name":"Bracket","state":"ready","estimate":{"seconds":120,"filament_mm":1500,"filament_g":4.5,"layers":60},"progress":0.0,"seconds_left":120}
```

| Field | Type | Presence |
|---|---|---|
| `id` | string | Required |
| `printer` | string | Required; printer ID |
| `name` | string | Required |
| `state` | string | Required: `ready`, `printing`, `paused`, `done`, `cancelled`, `failed`, or `ended` |
| `estimate` | object | Required; may be empty |
| `detail` | string | Optional; safe staged-file cleanup failure explanation |
| `progress` | number or null | Required; fraction from 0 to 1, null when unavailable |
| `seconds_left` | nonnegative integer or null | Required; null when unavailable |

### Estimate fields

| Field | Type | Meaning |
|---|---|---|
| `seconds` | nonnegative integer | Optional estimated print time in seconds |
| `filament_mm` | nonnegative number | Optional filament length in millimetres |
| `filament_g` | nonnegative number | Optional filament mass in grams |
| `layers` | nonnegative integer | Optional layer count |

Unavailable estimate fields are omitted. Preview paths are never included in JSON;
use the preview route.
Optional preview failures do not fail job preparation. Missing, unreadable, oversized,
or non-PNG backend previews are omitted; the route returns 404 with exactly
`This job has no preview.` when omitted. Backend preview reads are capped at 16 MiB
and preparation allows at most two seconds for copying them. PNG recognition checks
the signature only; pixel decoding is left to the viewer.

A prepared job is `ready`; start moves it to `printing`. Pause moves a printing job to
`paused`, and resume moves it back to `printing`. Completion yields `done`. Cancel accepts
ready, printing, or paused jobs and yields `cancelled`. Backend failures may yield `failed`.
The CLI tracked-job status report labels `ended` as “[unresolved](print.md#words-used-here)” without `--json`;
JSON and saved state retain `ended`. Other state labels keep their existing words.

`ended` is terminal: the execution ended, but its outcome is unresolved. PrusaLink uses it when a tracked execution disappears from idle
telemetry without an observed terminal result; observed FINISHED and STOPPED remain
`done` and `cancelled`. Duet uses it for every ending not caused by this companion's
cancellation or a halt, since standalone firmware does not report the outcome.
Repetier-Server uses it for every ending not caused by this companion's cancellation. BUSY cannot revive a terminal job.
Incompatible actions return 409. Printer pause and resume target that printer's active job.
See [Printer Stop and staged file cleanup](#printer-stop-and-staged-file-cleanup)
for the shared Stop, Cancel, Pause and Resume four-second limit, supported backends,
refusal response and when the sending deadline ends.

Jobs may expire; subsequent reads return 404. Dutchman Print retains finished jobs for one hour and
persists service jobs in its private data folder. Startup reloads tracked jobs and reconciles
attempted jobs with live status before control; unavailable printers stay tracked and controls
require live reconciliation. Clients must still handle expired jobs disappearing.
When the service stops, it releases printer connections within six seconds without sending
machine actions; durable job and safety checkpoints are retained.

## Print history

`GET /api/v1/history?printer=workbench&outcome=done&since=2026-10-01T00:00:00Z&limit=20`
returns finished tracked jobs and bed-clear acknowledgements, newest appended first.
Filters combine: `printer` matches the printer id, `outcome` matches a value below,
`since` includes records whose `ended_at` is at or after the RFC 3339 timestamp (offset
required), and `limit` defaults to 100, with a range of 1–10,000. Invalid filters return
400. Encode `+` in timestamps as `%2B`. Authentication and no-store policy match other
read routes. An empty result is `[]`.
The `outcome` filter also accepts [`unresolved`](print.md#words-used-here) for `ended` and
`unresolved%20after%20restart` for `unresolved_after_restart`. Existing codes remain
accepted, and JSON and CSV records retain their stored outcome codes.

`format=csv` returns the same filtered records as `text/csv; charset=utf-8`: a header row
of the record field names below in order, then one CRLF-terminated row per record, with
RFC 4180 quoting, empty cells for null, timestamps as stored, and `estimate` as its JSON
text. Any other `format` returns 400; JSON is the default.

`GET /api/v1/history/summary?printer=workbench&since=2026-10-01T00:00:00Z` filters as
above (`outcome` and `limit` are rejected) and returns every matching retained record
aggregated:

```json
{"total":{"jobs":3,"done":2,"failed":1,"cancelled":0,"stopped":0,"ended":0,
 "unresolved_after_restart":0,"ran":3,"success_rate":0.6667,"timed_jobs":2,
 "total_seconds":400,"average_seconds":200.0,"last_finished_at":"2026-10-03T01:00:00Z",
 "bed_clears":1},
 "printers":[{"printer":"workbench","jobs":3,"done":2, "...":"same fields as total"}]}
```

`jobs` counts finished jobs of any outcome; bed-clear acknowledgements are counted only
in `bed_clears`. `ran` counts jobs with a recorded Start attempt; it is not proof of delivery or success.
`success_rate` is `done / ran` (null when `ran` is 0). `total_seconds` sums `duration_seconds` over the `timed_jobs`
that have one, and `average_seconds` is their mean (null when none). `last_finished_at`
is the latest `ended_at` among jobs (null when none). Printers are sorted by id.
The CLI plain-text summary labels `ended` as “unresolved” and
`unresolved_after_restart` as “unresolved after restart”; JSON keys stay unchanged.
Authentication and no-store policy match the history route.

### History summary fields

| Field | Type | Meaning |
|---|---|---|
| `total` | object | Totals across matching records |
| `printers` | array of objects | Per-printer totals, sorted by printer id |

### History totals fields

| Field | Type | Meaning |
|---|---|---|
| `jobs` | integer | Finished jobs of any outcome |
| `done` | integer | Number of jobs with outcome `done` |
| `failed` | integer | Number of jobs with outcome `failed` |
| `cancelled` | integer | Number of jobs with outcome `cancelled` |
| `stopped` | integer | Number of jobs with outcome `stopped` |
| `ended` | integer | Number of jobs with [unresolved](print.md#words-used-here) outcome (code `ended`) |
| `unresolved_after_restart` | integer | Number of jobs with outcome `unresolved_after_restart` |
| `ran` | integer | Jobs with a recorded Start attempt; not proof of delivery or success |
| `success_rate` | number or null | Done jobs divided by ran; null when none ran |
| `timed_jobs` | integer | Jobs with a recorded duration |
| `total_seconds` | integer | Sum of recorded job durations |
| `average_seconds` | number or null | Mean recorded duration; null when none |
| `last_finished_at` | string or null | Latest job end time in UTC RFC 3339; null when none |
| `bed_clears` | integer | Bed-clear acknowledgements |

### Per-printer history totals fields

| Field | Type | Meaning |
|---|---|---|
| `printer` | string | Configured printer id |
| `jobs` | integer | Finished jobs of any outcome |
| `done` | integer | Number of jobs with outcome `done` |
| `failed` | integer | Number of jobs with outcome `failed` |
| `cancelled` | integer | Number of jobs with outcome `cancelled` |
| `stopped` | integer | Number of jobs with outcome `stopped` |
| `ended` | integer | Number of jobs with [unresolved](print.md#words-used-here) outcome (code `ended`) |
| `unresolved_after_restart` | integer | Number of jobs with outcome `unresolved_after_restart` |
| `ran` | integer | Jobs with a recorded Start attempt; not proof of delivery or success |
| `success_rate` | number or null | Done jobs divided by ran; null when none ran |
| `timed_jobs` | integer | Jobs with a recorded duration |
| `total_seconds` | integer | Sum of recorded job durations |
| `average_seconds` | number or null | Mean recorded duration; null when none |
| `last_finished_at` | string or null | Latest job end time in UTC RFC 3339; null when none |
| `bed_clears` | integer | Bed-clear acknowledgements |

CSV and JSON retain the same outcome codes; text history labels `ended` as
“unresolved” and `unresolved_after_restart` as “unresolved after restart”.

For example, plain-text `history` output for two unresolved records is:

```text
2026-10-03T01:00:00Z bench unresolved after restart Bracket
2026-10-02T01:00:00Z bench unresolved Gear
```

### History record fields

| Record field | Type | Meaning |
|---|---|---|
| `printer` | string | Configured printer id |
| `printer_kind` | string | Configured backend kind, or `simulated` |
| `job_id` | string or null | Tracked job id; null for bed clearance |
| `job_name` | string or null | Safe job label; null for bed clearance |
| `file_name` | string or null | Prepared basename (input for simulation); null for bed clearance |
| `file_size` | nonnegative integer or null | Prepared bytes (input for simulation); null for bed clearance |
| `source` | string or null | Prepared-from input basename when known; no local path |
| `outcome` | string | `done`, `cancelled`, `failed`, `stopped`, `ended`, `unresolved_after_restart`, or `bed_clear` |
| `started_at` | string or null | UTC RFC 3339 Start-attempt time; null if never attempted |
| `ended_at` | string | UTC RFC 3339 terminal observation or bed acknowledgement time |
| `duration_seconds` | nonnegative integer or null | Wall-clock duration, including pauses; null without a start |
| `estimate` | object or null | Preparation estimate fields from Job JSON; null for bed clearance |

`stopped` distinguishes printer Stop of tracked work from job Cancel; Job JSON remains
`cancelled`. A concurrent CLI Stop saves a best-effort receipt independently of the
service checkpoints. History uses it only for a matching cancelled file execution
started before the receipt. History reads also reconcile archived `cancelled` entries whose end time falls between the Stop request and successful receipt, before filtering, CSV export or summary counting. This retains one entry even if the service polled before the CLI saved its receipt. Older receipts without a request time continue to match pending jobs only. Missing or damaged receipts do not block actions.
`ended` means the execution ended with an [unresolved](print.md#words-used-here) outcome.
`unresolved_after_restart` means an attempted job could not be reconciled during a bounded
startup read (including a missing expired snapshot), except that a tracked job already
marked `stopped` keeps that outcome and gets a history record even if its snapshot expired.
The unresolved outcome does not assert success, alter machine state, or permit retries.
A refused Stop does not mark a job `stopped`. Each execution, keyed by printer id, job id, and start time, contributes at most one history record;
repeated reads and restarts do not duplicate it. History begins with jobs prepared after
this feature is installed; older tracked jobs without history metadata are not backfilled.

Bed-clear acknowledgements use `outcome: "bed_clear"`, printer identity, and `ended_at`;
other fields are null. No operator identity is known. This audit entry never restores
clearance. History writes are best effort and run outside machine-action responses.
Failures are logged without changing actions or status reads; this history route still
reports storage errors. Saturated background work is retried on the next history poll
using at most 5,000 in-memory tasks; pending snapshots coalesce to the newest state.
Restart recovery uses durable pending records, not the in-memory retry buffer.
Pending records are stored separately from safety state and migrate
from older safety files on startup. History disk writes hold no machine safety lock; Stop
calls the backend first and withdraws clearance even if the backend reports an error.
No external printer jobs are added to history.

The private `history.jsonl` retains the newest 10,000 records including acknowledgements,
independently of the one-hour job-file retention. It appends complete lines and syncs them;
rotation syncs an atomic replacement. A torn final line is skipped on read and repaired
before append. Complete corrupt lines produce a storage error. Labels contain at most
256 bytes, omit local directories, and redact URLs; credentials, backend addresses,
confirmation values, previews, and file contents are never serialized. See
[Print history](print.md#print-history) for storage and automatic lock release after a crash.

## Confirmation for machine actions

Before each machine action, request a server-issued challenge with
`POST /api/v1/confirmations` and JSON `{"action":"start","printer":"workbench","job":"JOB_ID"}`.
Actions are `start`, `cancel`, `stop`, `pause`, `resume`, and `clear`; `job` is required for start
and cancel and omitted for printer actions. Issuance re-reads the printer and refuses
incompatible actions with 409. Success is 201 with `id`, `action`, `printer`, nullable `job`,
`summary`, `observed`, and `expires_at` (Unix seconds). `observed` contains normalized `state`,
nullable vendor `detail`, `job_id`, `job_name`, optional `job_path`, `progress` (fraction rounded down to a whole
percent), and `needs_clearing`.

`POST /api/v1/confirmations` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/jobs/{id}/start` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/jobs/{id}/cancel` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).

### Confirmation challenge fields

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Single-use challenge id |
| `action` | string | Machine action being confirmed |
| `printer` | string | Printer id |
| `job` | string or null | Tracked job id for Start or Cancel |
| `summary` | string | Question to show verbatim before approval |
| `observed` | object | Fresh normalized printer observation |
| `expires_at` | integer | Expiry display hint in Unix seconds |

### Confirmation observation fields

| Field | Type | Meaning |
|---|---|---|
| `state` | string | Normalized printer state |
| `detail` | string or null | Safe vendor state detail |
| `job_id` | string or null | Backend live job identity |
| `job_name` | string or null | Live job name |
| `job_path` | string | Optional backend relative live path |
| `progress` | number or null | Fraction rounded down to a whole percent |
| `needs_clearing` | boolean or null | Whether bed acknowledgement is needed |

Action bodies and queries accept only the optional string `confirmation` field.
See [Request refusal details](#request-refusal-details) for content types, limits,
and rejection status codes.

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
For cancel, Stop, pause, and resume, progress and detail may advance; state, live identity,
live name, and optional live file path must still match.
Expired, consumed, and pre-restart confirmations for Start, Cancel, Stop, pause, resume,
and queue dispatch report [`sent: false`](#how-the-service-knows-nothing-was-sent) in API and command line JSON errors: nothing
was sent to the printer. Request and review a new confirmation.
An unused challenge from before a service restart returns 409 with
`The service restarted. Ask for a new confirmation.`
A changed observation returns 409 with
"The printer changed since you confirmed. Ask for a new confirmation." Invalid, expired, or consumed
challenges and reused header values also return 409 with
`This confirmation is no longer available. Ask for a new confirmation.` Issuance can refuse with
`This action is not possible now. Read fresh status and check bed clearance.`,
`This job has no saved review. Prepare and review the job again.`, or `Resolve Bambu alerts before starting: {detail}.`
(the last message includes the safe alert detail). Obtain a new challenge and confirmation;
never automatically repeat Start after an [uncertain](print.md#words-used-here) result.

The private data folder durably stores challenges and consumed ids until their expiry and
hashes of seen header values for at least ten minutes, across callers and restarts. Both
are consumed before attempting a backend action, including failed attempts. Header values
are never logged. Confirmation is separate from authentication. Standalone CLI prompts
and `--yes` create and consume the same observation-bound challenges internally.

## Request rejection details

History queries reject unknown fields and malformed values with 400. Queue JSON schemas reject unknown
fields; `job` and `target`, `position`, or `printer` are required for addition,
move, or queue challenge respectively. Optional `profile`, `kind`, and intent
`job` may be omitted or null.

### Request refusal details

Control refusal wording gives a next step, including printer controls for unsupported
actions. Error variants and the `sent` field retain their existing meaning.

After the browser-origin check, Dutchman Print checks login before route dispatch
(except `GET /healthz`). Missing or wrong login returns 401, including for an
otherwise wrong method. Authenticated wrong methods on known routes return 405
and an `Allow` header; unknown paths return 404. GET routes and
queue DELETE ignore request bodies; JSON syntax, media type and body size checks
do not apply to those bodies. Other bodyless routes ignore query fields.

Creating a confirmation, adding to the queue, moving a queue entry and creating a
queue confirmation read JSON bodies. They return 400 for malformed JSON, 422 for invalid
fields, 415 for a missing or wrong content type, and 413 above 4096 body bytes.
Schema errors use the JSON reader's own message.
Machine action routes instead require the confirmation header before parsing the
body: malformed JSON and unknown fields return 400 with `Use a confirmation id in
JSON.`; bodies above 4096 bytes return 400 with `Use a small confirmation body.`
Content-Type is not checked for these bodies. A missing challenge
returns 403 before resolving an unknown target. Queue dispatch first checks queue
membership, returning 404 for an unknown entry; queue confirmation creation returns
409 when the entry has no matching current proposal.

Upload bodies are 3MF or multipart, not JSON. Unknown raw-upload query fields return
400 with `Use each documented job field once.`; uploaded file bytes above the
configured limit return 413. JSON syntax checks do not apply to uploads.
Unknown job/printer ids return 404 on read routes. See [Job JSON and states](#job-json-and-states)
for missing previews. Encoded traversal ids cannot select private files;
they follow the same lookup or confirmation refusals as unknown ids.

Configuration errors prevent service startup before printer connections are created.
The command line reports the printer, field, and correction without echoing configured
values. Configured private values of at least six characters reused in labels or
setting names are redacted. Shorter nonempty private values are redacted only as
whole tokens, bounded by characters other than letters, digits, or underscores.
Unsupported backend and slicer kinds are named; simulator
fault values are omitted. File-open errors identify the selected config file. Orca
lookup errors ask you to check profile names, inheritance and `slicer.datadir` without
printing configured profile values or searched local folders. Correct the first error and
restart to check the remaining configuration.
No API response schema changes are involved.

## Errors

Offline HTTP printer `detail` may explain a refused connection, failed hostname lookup,
reply timeout, invalid JSON, missing required telemetry or HTTPS certificate verification
failure. Untrusted, expired and wrong-host certificates use the fixed sentence
"Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname."
These fixed messages contain
no backend address, credentials or reply content. No fields or error variants change;
[uncertain](print.md#words-used-here) machine commands retain their existing errors and HTTP status codes.

Offline HTTP printer `detail` also identifies proxy connection failure, timeout,
authentication, tunnel refusal and inability to reach the printer using the fixed
proxy diagnostic sentences. This applies to PrusaLink, OctoPrint, Moonraker, Duet
and Repetier-Server. These messages contain no proxy address or login; command
errors are unchanged.

The service expiry timer saves state only after expiry changes it, or to retry an
earlier save that failed or ran out of time. Status polling alone does not save job state.

A failed or timed-out state save adds `last_save_failed_at` to health and printer reports until
a save succeeds. Reports read it from memory without touching the disk.

State saves are limited to three seconds; a save that takes longer is refused and never
replaces the file later. Actions that need the save get the 503 "could not save its
state" refusal. Stop and Cancel wait at most 250 milliseconds per confirmation save and
three seconds for the save after the action; a timeout there uses the existing 500 "was
sent" error. Confirmations stay single use in memory. Stop and Cancel confirmation
checks read live identity independently of a pending Start state save. Prepared input
is still checked against the unchanged review for that save.

State reads are limited to three seconds too, and the requests Stop and Cancel need wait for initialization at
most about one second each, however many other requests are waiting. While a saved file cannot be read, requests
get its 500 refusal, with the following Stop and Cancel exceptions: `GET /api/v1/printers` lists each printer
with the problem in `detail` and at most `stop` in `controls`, and a `stop` confirmation and
`POST /api/v1/printers/{id}/stop` work as usual. A `cancel` confirmation and
`POST /api/v1/jobs/{id}/cancel` also bypass initialization after that bounded wait,
provided the tracked job record is already available. They retain the ordinary fresh
confirmation, live identity checks and single-use consumption; an unavailable job is
refused, never inferred from the printer's current print. These fallback actions write
to none of the saved files and add no history record.

If Start, pause, resume, Cancel, or Stop succeeds but the following checkpoint fails,
the response remains HTTP 500 with the same `error` string field. The message names the
action first, for example: "Stop was sent. Cannot keep the job files. Check the private
data folder and the printer's status." This confirms sending, not completion. If the
backend action fails too, its error and status take precedence over the checkpoint error.

Error JSON documents are capped at 64 KiB, including escaping. Oversized messages
retain a UTF-8 prefix; the delivery marker is preserved. CLI plain-text errors and
status messages share this budget, reserving 64 bytes for formatting; control
characters become spaces, except newlines in multiline messages.

All unsuccessful responses have a JSON object with a required `error` string. Optional
delivery information is defined in
[How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
For example:

```json
{"error":"Choose a printer."}
```

### How the service knows nothing was sent

The optional `sent` field has JSON type boolean and is present only with the value
`false`, when the service knows that none of this action's command reached the
printer. Clients must treat its absence as “may have been sent”. It is never `true`
or `null`. The following routes can return this field on errors:

- `POST /api/v1/printers/{id}/pause`
- `POST /api/v1/printers/{id}/resume`
- `POST /api/v1/printers/{id}/stop`
- `POST /api/v1/printers/{id}/clear`
- `POST /api/v1/confirmations`
- `POST /api/v1/jobs/{id}/start`
- `POST /api/v1/jobs/{id}/cancel`
- `POST /api/v1/queue/{id}/confirmations`
- `POST /api/v1/queue/{id}/dispatch`

The status code and `error` message are the same as without it.
That covers a refusal or failed check before the command is written, such as a rejected
login, a failed connection for the command itself, and the four seconds running out before
writing begins. Bambu MQTT and Elegoo SDCP control connection failures (including DNS,
connection refusal and TLS handshake failures) report nothing sent while the command is
still queued. Status connection failures remain offline. Once writing starts, a
failure is [uncertain](print.md#words-used-here), including a lost reply, and the reply has no `sent` field. On Duet,
a preliminary pause that may have been written prevents `sent: false`, even if Stop
itself never went out or its deadline expires.
For example: `{"error":"Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.","sent":false}`.
An unsupported Stop also returns HTTP 409 before dispatch:

```json
{"error":"Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban.","sent":false}
```

The field is omitted for all other errors, including other refusals and uncertain
outcomes. A failed PrusaLink status connection after dispatch cannot establish
`sent: false`. Absence does not establish that a
command was sent or completed.
The command line also prints `Nothing was sent to the printer.` on stderr for
refusals known to have sent nothing, including without `--json`. The extra line is omitted when the message already
contains “nothing was sent”, “[not sent](print.md#words-used-here)” or “was not sent” (case-insensitive). Other failures omit this line;
its absence does not establish delivery. Both kinds of failure exit unsuccessfully.
Clients may use `sent: false` to recognize that nothing was sent without parsing
the message; any retry still requires fresh status and confirmation. A Cancel with
`sent: false` leaves no cancellation mark of its own: subsequent job reads do not
cancel the job because of that refusal, and a fresh confirmed Start or Cancel
remains available. Concurrent sent or pending Cancels retain their marks.

Origin rejection is 403 with `Use this server's origin or a configured public origin.`
Authentication rejection is 401 with `Sign in to use Dutchman Print.` Backend not-found
errors are 404 with `Printer or job not found. Check its id.` Busy errors are 409 with
`The printer is busy. Wait for its current job to finish.` Unavailable and authentication
backend errors are 503 with `The backend is unavailable or offline. Try again later.` or
`Printer authentication failed. Check its configured credentials.` When Print cannot save
before an action, it refuses with 503 and `Print could not save its state, so nothing was sent to the printer. Check
the private data folder and its free space.` Backend refusal text
is returned with 409; backend failure text with 500.

Messages are suitable for people and contain no credentials, confirmation values, or private
backend addresses. Clients branch on status codes rather than matching message text.

| Status | Meaning |
|---|---|
| 400 | Missing or malformed fields, interrupted upload or unreadable multipart body, or invalid 3MF contents |
| 401 | Authentication required or credentials refused |
| 403 | Browser origin refused or machine confirmation header missing, malformed, or duplicated; missing challenge id |
| 404 | Printer, job, preview, or route not found |
| 405 | Method not allowed; `Allow` names permitted methods |
| 409 | Printer busy, incompatible job state, or backend refusal |
| 413 | Upload (including multipart text reads) or JSON body size limit exceeded (machine actions return 400) |
| 415 | Unsupported upload content type, or a JSON request without `application/json` (not checked for machine actions) |
| 422 | JSON has the wrong field types, missing required fields, or unknown fields (machine actions return 400) |
| 500 | Storage, preparation, or backend failure |
| 503 | Backend unavailable/offline, insufficient storage, or upload/job/confirmation capacity exhausted |

Local file-open, check-folder creation, and staging-copy failures during 3MF validation
return 500, with the existing validation message. Invalid archive contents return 400.

Capacity and storage limits may vary between implementations. Retry transient failures
later; a machine action retry requires another confirmation and a fresh header value.

Slicer selection belongs to the companion's private configuration: named
`[slicers.<name>]` tables and each printer's optional `slicer` name determine preparation.
The API does not accept a slicer override. Certificate enrollment uses the standalone
`dutchman-print fingerprint <printer> [--json]` command described in
[the companion guide](print.md#bambu-lab-lan-control-experimental); it adds no HTTP route.

For PrusaLink, preparation reads the resolved `nozzle_diameter` setting from PrusaSlicer's
output text G-code comments (first and last 256 KiB). Missing, ambiguous, or multiple-nozzle
settings are refused. When `/api/v1/info` omits `nozzle_diameter` (including null),
PrusaLink uses the installed `nozzle_diameter` from private printer config. Missing both or
invalid reported values block preparation. A reported diameter takes precedence. Before
upload the sliced value must match the reported diameter or configured fallback; a
mismatch names both diameters and requires a matching nozzle or a newly sliced profile.
There is no per-printer mismatch override. Serial, firmware, MMU capability, and all returned
identity fields retain the same checks for embedded and Pi-hosted PrusaLink. Both use text
G-code. Upload storage comes from `/api/v1/storage`: exactly one available writable entry,
or the configured `storage` path name, with sufficient reported free space. Ambiguous
selection is refused before upload. The selected path is retained for Start and cleanup.

For Bambu, `detail` includes active HMS hexadecimal codes and Bambu wiki links.
Fatal/serious HMS alerts block Start; any HMS alert during PAUSE requires attention
and blocks Resume. FINISH/FAILED without an active fault are idle terminal states:
clearance can be acknowledged with a `clear` challenge, followed by a separate Start
challenge. A terminal job's existing `print_error` is historical; one appearing or
changing afterward is active. Historical job identity can remain in the report.

Bambu readiness uses a live MQTT connection and any incoming message within 30 seconds.
Deltas merge with cached fields, including while reconnect full-report requests are
paced, except readiness: after a reconnect, Start waits for the printer to report it again. Stop requires live telemetry and the matching last-known execution identity.
Pause and Resume additionally require the start time reported on the current MQTT
connection; unrelated deltas cannot authorize them after reconnect.
Before upload, sliced `nozzle_diameter` and any specified `nozzle_type` must match the
installed nozzle; each `filament_type` must match its mapped AMS `tray_type` or the
single-filament external `vt_tray.tray_type`. Unknown values and mismatches are refused
with no override. These checks also apply to command line actions.

PrusaLink and Bambu commands wait for matching telemetry for up to 25 seconds for
start/stop and 10 seconds for pause/resume. Pending is announced on stderr before an
unconfirmed outcome is returned. Waiting never resends a command. Read status after
an uncertain outcome before confirming another action.

Uploads to PrusaLink, Bambu FTPS, OctoPrint, Moonraker, Duet, and Repetier-Server use a 30-second transport
idle timeout, reset by byte progress, rather than a fixed total deadline. Once the whole body has
been written, the printer's reply gets 60 seconds, since storing the file or draining socket
buffers moves no bytes. Failed or
uncertain PrusaLink and Bambu uploads attempt deletion of the staged remote file before
returning an error and never send Start. Unconfirmed cleanup requires inspection and
removal in the printer's storage before preparing again.

## Printer Stop and staged file cleanup

`POST /api/v1/printers/{id}/stop` stops the freshly challenged live execution, including
work started from a printer screen or another client. Request a `stop` challenge without
`job`; show its summary including the live name, identity, state and progress. Stop is
available in printing, paused and attention, requires no bed acknowledgement, and withdraws
clearance even if its result is [uncertain](print.md#words-used-here). Identity or name replacement refuses the
command; progress changes are allowed. The backend rechecks the identity before sending.
Success returns fresh Printer JSON and updates a matching tracked job to its confirmed
outcome. External jobs are not added to the prepared-job list.

PrusaLink addresses the live job ID; OctoPrint cancels only the same live origin/file path;
Moonraker requires the same history execution and filename; Bambu requires the same
subtask name and positive start time; Duet requires the same live file path and pauses a
running job before sending `M0`; Repetier-Server refuses printer-level Stop because
`stopJob` names no job (use Cancel for tracked work);
Elegoo resin requires the same `TaskId` and `Filename`, sends
command 130 once, waits up to 10 seconds for its `Ack`, and is confirmed by STOPPED for that
task. OctoPrint cannot distinguish another execution of
the same file. Stop waits up to 25 seconds, sends once, and returns 409 when unconfirmed.
After confirmation, Stop, Cancel of a running job, Pause and Resume have four seconds
to begin sending, including waiting for another command to the same printer and
readiness and identity checks. For Pause and Resume this applies to PrusaLink,
OctoPrint, Moonraker (including Snapmaker U1), Bambu and Duet (including DSF);
unsupported controls remain unavailable. If it cannot go out in time,
nothing is sent, even later after a reconnect; read fresh status and confirm again.
Expiry returns HTTP 409 with [`"sent": false`](#how-the-service-knows-nothing-was-sent) and
"Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."
Cancel, Pause and Resume use the same deadline refusal as Stop (HTTP 409).
The service classifies refusals before sending independently of their message wording.
Unsupported controls, missing tracked jobs, and identity or readiness changes detected
before sending are also [not sent](print.md#words-used-here), including for Pause and Resume
and in the simulated backend. A printer that refuses the connection, the login or a status check before the command is written also gets [`"sent": false`](#how-the-service-knows-nothing-was-sent); a failure after the command may have gone out does not. Duet Stop retains an uncertain outcome after its preliminary pause. This refusal uses up the confirmation but
does not record a stopped job, save a Stop receipt, or require a new bed check; an existing
bed-check requirement remains. A command already being sent is never cut off: Duet's pause before Stop may finish, but
the Stop itself must still start within the original budget. Its outcome reconciliation
is allowed to finish. Once dispatch
returns, including a refusal before sending, saving the job state and cleaning up finish
outside the four-second limit. PrusaLink staged-file DELETE requests are cleanup, so they remain allowed after dispatch returns.

Requesting and using a Stop or Cancel confirmation each allow at most four seconds
to read the live printer identity, regardless of the bed-clearance polling interval.
If that read times out, no command is sent. After a send begins, a timeout can leave
the outcome uncertain; read fresh status and never repeat the command automatically.

The same per-printer command locking and pending-wait preemption apply as for cancel.

Status and history reads, including startup reconciliation, retain staged files and
only update local reports. Explicit Cancel, Stop, or forgetting a job may delete its
recorded unique staged file once fresh status establishes that it is no longer live.
External files are never removed. Unavailable status, a live file, or a deletion failure
leaves a safe explanation in the job's optional `detail`; the terminal outcome is retained.
Forget a completed job to request cleanup; later status reads do not retry deletion.
GET and HEAD requests do not run expiry cleanup. The periodic expiry worker and
mutating requests retain their existing cleanup behavior.

Bambu commands share the monitoring MQTT connection. Replies are matched by `sequence_id`;
a matching acknowledgement still requires fresh execution telemetry. Reconnect does not
replay sent commands. Stop and Cancel use a separate bounded queue with deadline-limited
backpressure instead of a full-queue refusal. The worker checks it before events and other
commands, and it interrupts reconnect backoff. Fresh telemetry and execution identity
checks still apply, on the same MQTT connection. Bambu upload refuses an explicit `sdcard: false` report. During PREPARE
and RUNNING, `detail` adds the activity from `stg_cur`, with unknown codes shown numerically.
If `nozzle_temper` is unavailable, the scalar nozzle temperature uses extruder 0, falling
back to extruder 1; `detail` lists the available per-extruder temperatures. Packed temperatures
use the low sixteen bits for current temperature. Bed leveling defaults on and can be
disabled explicitly with `start_profile.bed_leveling = false`.

## Print farm queue

These additive v1 routes operate on the running service's private, durable FIFO queue.
They use the same authentication and origin checks as job routes. Nothing starts
without an explicit confirmed dispatch.

| Method and path | Request | Success |
|---|---|---|
| `GET /api/v1/queue` | No body | 200, entry array in FIFO order |
| `POST /api/v1/queue` | `{"job":"JOB_ID","target":"any","profile":null,"kind":null}` | 201, entry |
| `DELETE /api/v1/queue/{id}` | No body | 204, membership removed; job records retained |
| `POST /api/v1/queue/{id}/move` | `{"position":0}` (zero-based, within queue) | 200, ordered entry array |
| `GET /api/v1/queue/proposals` | No body | 200, proposal array in FIFO order |
| `POST /api/v1/queue/{id}/confirmations` | `{"printer":"workbench"}` | 201, ordinary Start challenge |
| `POST /api/v1/queue/{id}/dispatch` | Ordinary confirmation JSON or query, plus `Plugin-Confirmation` | 200, tracked job |

`POST /api/v1/queue/{id}/confirmations` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).
`POST /api/v1/queue/{id}/dispatch` delivery errors follow [How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent).

### Queue entry fields

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Queue entry id |
| `job` | string | Original prepared job id |
| `target` | string | Printer id or `any` |
| `profile` | string or null | Optional profile filter |
| `kind` | string or null | Optional backend kind filter |
| `reason` | string or null | Safe refusal explanation |
| `prepared` | string or null | Bound prepared job id |
| `attempted` | boolean | Whether dispatch has been attempted; an attempted entry cannot dispatch again |

### Queue proposal fields

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Queue entry id |
| `printer` | string or null | Proposed compatible printer id |
| `reason` | string or null | Explanation when no printer is proposed |

Reading queue proposals clears an unattempted entry's stored refusal reason when fresh
matching selects a printer for it; the queue list itself only reads. Printer status
reads during queue matching run outside the queue lock, including confirmation and
dispatch matching. The full queue is rechecked before applying results; concurrent
changes trigger fresh matching. Queue list and add remain available during these
reads, and Stop and Cancel do not acquire the queue lock. Attempted entries retain their
reasons and reservations. Confirmed dispatch clears the old reason before backend
Start; a new failure records its own reason. Old reasons do not affect matching.
Stored refusal reasons are limited to 1 KiB. Add accepts a ready job from `POST /api/v1/jobs` once; profile
and kind are optional filters. Filters and fields are plain text of at most 256 bytes.
Add, move, and queue challenge bodies are limited to 4 KiB. Capacity is 5,000 entries.
Queue mutations share the service's state-write lock and use durable private state
replacement. Entries and their job files survive restart and normal job expiry while
queued. Remote bed acknowledgements are still withdrawn at restart.

Each proposal has `id`, nullable `printer`, and nullable `reason`. Without a match,
`reason` is the stored refusal, otherwise the first otherwise eligible, unreserved
printer's `needs_clearing_reason` when `needs_clearing` is true, or
`No compatible idle printer with a cleared bed is available.` if no such reason exists.
This explains bed checks after Stop, cancellation of a started job, or service restart.
Matching reads fresh
printer status, requires `idle`, `needs_clearing: false`, and `start` in `controls`,
and compares backend kind and resolved printer, print, and filament preset names
against the original preparation. Absent presets must match absent presets. Optional
profile/kind filters must match too. Candidates use configured printer order; each
printer is proposed at most once, assigned to its earliest compatible entry. Entries
without a match do not prevent later entries matching different printers. Matching
has a 30-second deadline (503 on expiry). Proposals themselves are advisory. Before
matching, every attempted entry with a bound job reserves that job's printer while the
entry remains queued, regardless of FIFO position or still-idle telemetry. Reservations
also remain after [uncertain](print.md#words-used-here) failure and restart; reconcile the execution before removing its entry.
If a bound printer lookup fails, matching returns an error without proposals. An attempted
entry without a bound job reserves nothing.

To dispatch, first request the queue entry's challenge for its current proposed printer.
The server reuses the original job when it was prepared for that printer, or prepares
a new job from the retained input for a different printer, applying all existing
preparation checks. `prepared` records the binding. A reviewed entry remains bound
to that printer; before any attempt, remove and re-add the original job to change it.
The returned challenge is the existing observation- and digest-bound `start` challenge
for that printer and the bound job. Show its summary verbatim and obtain approval.
Clearance requires its own ordinary printer Clear challenge and action first.

Send the challenge once to dispatch, with the ordinary unique 64-character lowercase
hexadecimal `Plugin-Confirmation` header. Dispatch rechecks the proposal and consumes
the confirmation under the ordinary single-use rules. It checks controls and bed
readiness, then starts the job under the same rules as direct Start. Direct job Start refuses queued source or bound jobs; use queue
dispatch. Invalid/missing confirmations, changed observations, missing clearance, and
backend refusals retain the entry and record a safe `reason`. Dispatch uses the normal
403/409 errors, or backend/storage error codes. Success removes membership and returns
the bound tracked job. The original prepared record remains available.

Before calling backend Start, the entry is durably marked `attempted: true`. This
marker is cleared only when backend Start explicitly reports that nothing was sent
([`sent: false`](#how-the-service-knows-nothing-was-sent) in the API and queue CLI JSON error). The entry stays queued with its
reason and releases its printer reservation; dispatch requires a fresh confirmation.
If saving the cleared marker fails, restart conservatively retains the reservation.
Otherwise the entry can never dispatch again, including after an uncertain result, storage failure,
or restart; a crash after success may leave this blocked entry in the queue. Read
`GET /api/v1/jobs/{prepared}` to reconcile the outcome. No queue request or background
work automatically retries Start. Normal tracked-job controls remain available with
their own fresh challenges. Removing an entry never cancels or retries its execution.

### Service id validation

Service job and queue entry ids contain exactly 32 lowercase hexadecimal characters.
A malformed job id in a queue addition returns 400; other job routes only look ids up and
answer 404 for an unknown id.
Queue and saved-job state loaded from disk must also contain valid ids; invalid state
returns a generic 500 error before filesystem operations can use those ids. This does not
change printer ids or backend-reported job identities. Preview paths are derived from the
validated service job id and the fixed filename `preview.png`; stored preview paths are
not followed. The JSON schemas are unchanged.

Cura slicers use configuration-only `definition` and ordered `settings` JSON paths.
Their G-code TIME seconds and filament metres populate the existing estimate seconds
and filament_mm fields; FLAVOR adds no report field. See [the guide](print.md#slicer).

The standalone `check <printer>` command uses fresh backend printer reports twice and
optional local preparation without any machine action or upload. The [HTTP checklist route](#read-only-checklist) returns the same status report,
without local preparation. Its diagnostic JSON and saved normalized reads are documented in
[the command guide](print.md#read-only-checklist-command).

REST printer transports can use a configured HTTPS CONNECT proxy for HTTP or HTTPS
printers, or an HTTP CONNECT proxy for HTTPS printers (PrusaLink also permits HTTP printers). Proxy TLS verifies the proxy
hostname using system trust before sending credentials or CONNECT. This does
not change job API fields or machine confirmation requirements. Proxy refusals
return credential-free transport errors and never authorize an automatic start retry.

Profile names beginning with a hyphen are refused with "Profile names can't start with '-'. Choose a name without a leading hyphen." The same correction applies to CLI and configured profiles.

Network printer status reads have a four-second deadline even when a peer accepts a
connection but leaves its reply incomplete. A failed HTTP read maps to an offline
printer report; telemetry monitors report offline when no fresh report is available.
Bambu one-shot cleanup uses the same read budget. No schema fields change.

PrusaLink backend addresses accept HTTP or HTTPS, including HTTPS reverse proxies.
HTTPS verifies system certificate trust and the hostname; redirects are refused.
Authentication, confirmation requirements, and request deadlines are unchanged.

Credential privacy applies to printer status and refused commands as well as
connection and reply errors. API responses must never repeat configured printer
credentials or authentication values obtained from a printer.

## Standalone command line JSON

See [Commands](print.md#commands) for JSON command selection, success and error
output, declined confirmations, and the result retained after a post-action save
failure. [Exit codes](print.md#exit-codes) defines process status codes.

## Service shutdown

See [Service shutdown](print.md#service-shutdown) for the shutdown deadline,
pending requests, history writes, reconciliation after restart, and service-manager
settings that allow at least ten seconds before forced termination.
