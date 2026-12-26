# Print job API version 1

This is an open HTTP protocol for preparing 3MF, STL, and already sliced print jobs and controlling their execution.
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
| `GET /` | No body | 200, the read-only [farm page](print.md#farm-page) of Dutchman Print as `text/html`; not part of the job API. 404 when turned off |
| `GET /farm` | No body | The same page as `/` |
| `GET /farm.js` | No body | 200, the farm page's script |
| `GET /farm.css` | No body | 200, the farm page's style sheet |
| `GET /api/v1/history` | Optional `printer`, `outcome`, `since`, `limit`, and `format` (`json` or `csv`) query fields | 200, array of history records, newest first; `text/csv` with `format=csv` |
| `GET /api/v1/history/summary` | Optional `printer` and `since` query fields | 200, per-printer and total job counts, rates, and print times |
| `GET /api/v1/printers` | No body | 200, array of printer objects |
| `GET /api/v1/printers/{id}/check` | No body | 200, read-only checklist report, described below |
| `GET /api/v1/jobs` | Optional `printer` query field | 200, [prepared jobs that wait](#list-waiting-jobs), newest first |
| `POST /api/v1/jobs` | Raw 3MF, raw STL, raw sliced G-code, or multipart, described below | 201, prepared job object |
| `GET /api/v1/jobs/{id}` | No body | 200, current job object |
| `GET /api/v1/jobs/{id}/preview.png` | No body | 200, `image/png`, or 404 when unavailable |
| `POST /api/v1/confirmations` | Action, printer, optional job JSON | 201, confirmation challenge |
| `POST /api/v1/jobs/{id}/start` | Confirmation id in JSON or query; confirmation header | 200, resulting job object |
| `POST /api/v1/jobs/{id}/cancel` | Confirmation id in JSON or query; confirmation header | 200, resulting job object |
| `POST /api/v1/printers/{id}/stop` | Confirmation id in JSON or query; confirmation header | 200, fresh printer object |
| `POST /api/v1/printers/{id}/pause` | Confirmation id in JSON or query; confirmation header | 200, resulting active job object |
| `POST /api/v1/printers/{id}/resume` | Confirmation id in JSON or query; confirmation header | 200, resulting active job object |
| `POST /api/v1/printers/{id}/clear` | Confirmation id in JSON or query; confirmation header | 204, bed clearance acknowledged |
| `GET /slicer/api/version` | A printer's key in `X-Api-Key` | 200, version object for a slicer's Test button; see [Uploads from slicers](#uploads-from-slicers) |
| `POST /slicer/api/files/local` | A printer's key in `X-Api-Key`; multipart `file` | 201, upload object; the job waits for review |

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

Servers may require HTTP Basic authentication on all other routes, except the two
[slicer routes](#uploads-from-slicers), which take a printer's key instead. A 401 response includes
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

An STL body, binary or text, uses `Content-Type: model/stl` with the same query parameters.
Text G-code that is already sliced uses `Content-Type: text/x.gcode`, also with the same parameters.
Binary G-code (`.bgcode`), for PrusaLink printers, uses `Content-Type: application/x-bgcode`.
Leave out the three profile fields: they are refused with 409.

Scripts may instead send `multipart/form-data` with exactly one `file` part whose filename
ends in `.3mf`, `.stl`, `.gcode`, or `.bgcode`, and the following text parts. Multipart fields come from the body, not the
query string. Long uploaded filenames are sanitized and shortened as display metadata,
preserving the `.3mf`, `.stl`, `.gcode`, or `.bgcode` ending; stored inputs use companion-built paths. An explicit
`name` remains limited to 256 bytes of plain text.

| Field | Type | Required | Meaning |
|---|---|---|---|
| `printer` | string | Yes | Printer ID from the printer list |
| `name` | string | No | Display name; defaults to the uploaded filename for multipart, `input.3mf`, `input.stl`, `input.gcode`, or `input.bgcode` for raw bodies |
| `printer_profile` | string | No | Backend printer profile name |
| `print_profile` | string | No | Backend print profile name |
| `filament_profile` | string | No | Backend filament profile name |
| `plate` | number as text | No | Plate of an already sliced 3MF to print, a whole number from 1. Bambu printers only |

Each supplied field is nonempty plain UTF-8 text, at most 256 bytes, with no control
characters. Duplicate and unknown fields are refused with 400. Preparing a job never starts
printing and requires no confirmation header. The response arrives after preparation and
has state `ready`. Slicing and profile interpretation belong to the backend.

Both upload forms have the same size and 3MF validation limits. A 3MF must be a readable
zip with a regular `3D/*.model` part. Servers bound entry counts and actual expanded bytes
and refuse paths outside the extraction folder. Dutchman Print defaults to 200 MiB of
uploaded file bytes, 5,000 zip entries, and 2 GiB expanded bytes. Unsupported media types
return 415 with a message naming the accepted forms. Uploads are streamed to private job
storage and removed on failure, also when the connection is lost. A folder left because the
service itself was ended mid-upload is removed at its next start.

An STL has no units or print settings. Millimetres are assumed, and the settings come from
the slicer's presets. The prepared job says so in `estimate.note`, and so does the summary of
its Start confirmation. Dutchman Print refuses with 409 when slicing is off or a needed preset
is missing, naming the preset. It returns 400 when the STL has no triangles, its triangle count
does not match the file length, a coordinate is not a finite number, a text line is over 1,024
bytes, or the contents do not match the declared type. The upload size limit is the same as for
3MF. See [STL files](print.md#stl-files).

An already sliced file is kept as it is and passes the same checks as a freshly sliced one. Dutchman
Print takes text G-code for printers that are sent text G-code, binary G-code for PrusaLink printers,
and a sliced 3MF, sent as an ordinary 3MF, for Bambu printers. Text G-code may hold UTF-8 text other
than ASCII only in comments (see [Already sliced files](print.md#already-sliced-files)). It returns
400 for binary G-code that cannot be read or that is named or sent as text, such characters outside
a comment, text that is not UTF-8, a file without G-code commands, or contents that do not match the
declared type. It returns 409 when the file does not fit the printer's nozzle or tool, has no nozzle
diameter, comes with profile fields, or is binary G-code for another kind of printer. It also returns
409 when the file names a printer model that matches neither the printer's `model` nor a name in its
`sliced_for` setting, and when a tool command or a line break in it cannot be read for certain. A 3MF
with two zip entries of one name is refused with 400. For a printer with a `build_volume` setting,
it returns 409 for any file that extrudes outside it, also one that Dutchman Print sliced;
`estimate.note` then says whether the file could be compared (see
[Build volume](print.md#build-volume)). A text or binary file whose last heating commands leave the
nozzle or bed heating is not refused: `estimate.note`, and so the summary of the Start confirmation,
say that the file does not show a complete end. `estimate.sliced` is then `true`, and
`estimate.note` and the summary of the Start confirmation say what was not checked, and whether the
printer model could be compared. See
[Already sliced files](print.md#already-sliced-files).

A sliced 3MF can hold several plates. `plate` chooses one. Without it, a file with one sliced plate
prints that plate, whatever its number, and a file with several is refused until `plate` chooses
one. `estimate.note`, and so the summary of the Start confirmation, names the plate. The job keeps
its plate for its queue copies and after a restart. It returns 409 when the file has no such plate,
or has several and `plate` is missing, listing the plate numbers, and when `plate` comes with anything but an already sliced 3MF
for a Bambu printer. It returns 400 when `plate` is not a whole number from 1.

## List waiting jobs

`GET /api/v1/jobs` lists the jobs that are prepared and wait for a person: state `ready`, never
started, and not expired. It is how to find a job when its id was not kept. It takes one optional
query field, `printer`, a printer ID; other fields are refused with 400, and an unknown printer has
no jobs. It needs the same sign-in as the other routes. It reads stored jobs only: it contacts no
printer and saves nothing.

### Waiting job list fields

| Field | Type | Meaning |
|---|---|---|
| `jobs` | array | At most 100 waiting jobs, newest first; each has the fields below |
| `more` | boolean | `true` when more jobs wait than are listed |

### Waiting job fields

The [job fields](#job-json-and-states), and:

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Job id |
| `printer` | string | Printer ID the job was prepared for |
| `name` | string | Display name |
| `state` | string | Always `ready` here |
| `estimate` | object | As in [Estimate fields](#estimate-fields) |
| `detail` | string | Optional; as in a job |
| `progress` | number or null | As in a job |
| `seconds_left` | nonnegative integer or null | As in a job |
| `added_at` | nonnegative integer | When the job was added, Unix seconds |
| `expires_at` | nonnegative integer | Optional; until when the job is kept, Unix seconds. Absent for a queued job, which stays while its entry does |
| `queued` | boolean | `true` when a [queue](#print-farm-queue) entry holds the job. Start it through the queue; the job's own start route refuses it |

A job prepared for another printer by a queue confirmation is not listed beside the entry's own job.

## Uploads from slicers

Slicers can upload to an OctoPrint host by themselves. Dutchman Print offers the small part of
OctoPrint's documented REST API that this needs, for slicers only; other clients use
`POST /api/v1/jobs`. It is off unless the config turns it on. Setup is in
[Upload from a slicer](print.md#upload-from-a-slicer). No real slicer has been tried with it yet.

- **Key.** Both routes need exactly one `X-Api-Key` header with the key of one printer. That key
  replaces HTTP Basic authentication on these two routes, opens no other route, and decides the
  printer. A missing or wrong key returns 403, also with a correct login.
- **Off.** Every path under `/slicer` returns 404, after the login check.
- **Other paths and methods** under `/slicer` return 404, never 405.
- **Browsers.** The upload follows the same cross-site rules as every other POST.

`GET /slicer/api/version` returns `api`, `server`, and `text`, all strings. `text` starts with
`OctoPrint`, which slicers look for, and names Dutchman Print.

`POST /slicer/api/files/local` takes `multipart/form-data` with one `file`: text G-code, binary
G-code for a PrusaLink printer, or a sliced 3MF for a Bambu printer. It follows the rules, limits, and errors of an
[already sliced upload](#prepare-a-job), and the file name becomes the job name. A project that still
needs slicing, an STL, a 3MF with several sliced plates (the route takes no `plate`), or a 3MF for a
printer that takes text G-code returns 400. Another content
type returns 415. The answer has a `Location` header with the job's path, and this body:

```json
{"files":{"local":{"name":"part.gcode","path":"part.gcode","origin":"local","refs":{"resource":"/api/v1/jobs/0123456789abcdef0123456789abcdef"}}},"done":true,"effectiveSelect":false,"effectivePrint":false}
```

| Field | Type | Meaning |
|---|---|---|
| `files.local.name`, `files.local.path` | string | The job's name. Print has no folders |
| `files.local.origin` | string | Always `local` |
| `files.local.refs.resource` | string | Path of the job object; reading it needs the login, not the key |
| `done` | boolean | Always `true`: the job is prepared |
| `effectiveSelect`, `effectivePrint` | boolean | Always `false`: nothing was selected or started |

**An upload never starts a print.** With `print` or `select` set to anything but `false`, `0`, `no`,
`off`, or nothing, the upload is refused with 409 and not kept. It is not stored with a note, because
slicers do not show the answer to an upload that worked, so the person would wait for a print that
never begins. Other form fields, such as `path`, are ignored.

A slicer sends its whole file before it reads the answer. So after a refusal of the form or file,
Print first reads on, for at most a minute and at most the upload limit (200 MiB) more. A very large
file can therefore end in a closed connection in the slicer instead of the "too big" message.
Refusals made before the file is looked at, such as a wrong key, uploads turned off, or the
cross-site check, are answered at once and the rest is not read.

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
| `tracked_job_id` | string | Optional; the service's own id for the job that is printing or paused, for `GET /api/v1/jobs/{id}` and its preview. Only in the printer list, and only for a job this service started. It can be missing from a single report while the service saves its state |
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
The simulated `unsent_controls` and `uncertain_controls` lists do the same for Start, Pause, Resume, Cancel, and Stop; the command line prints the same error document as the API.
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
running job (including one in `changingTool` or `resuming`) is first paused with `M25`; an
unconfirmed pause does not send `M0`. Stop and Cancel must send `M0` within four seconds of
confirmation, so the wait for the pause ends there. Waits otherwise match Moonraker. Login uses `rr_connect`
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
| `note` | string | Optional; what was assumed or not checked about the file, in plain words. Present for an STL, an already sliced file, a 3MF whose objects start at different heights, a project with parts off the bed, any file for a printer with a `build_volume` setting, an OrcaSlicer project with several plates, and one that OrcaSlicer counts as saved by a newer version. Show it when the job is reviewed; do not parse its wording |
| `sliced` | boolean | Optional; `true` when the file was sliced before it was sent. Omitted otherwise. Such a job can only be queued for its own printer |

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
Text that a spreadsheet could run as a formula gets a leading single quote, as in
[`history --csv`](print.md#summary-and-csv); JSON keeps the exact text.

`GET /api/v1/history/summary?printer=workbench&since=2026-10-01T00:00:00Z` filters as
above (`outcome` and `limit` are rejected) and returns every matching retained record
aggregated:

```json
{"total":{"jobs":3,"done":2,"failed":1,"cancelled":0,"stopped":0,"ended":0,
 "unresolved_after_restart":0,"ran":3,"success_rate":0.6667,"timed_jobs":2,
 "total_seconds":400,"average_seconds":200.0,"last_finished_at":"2026-10-03T01:00:00Z",
 "bed_clears":1,"estimated_filament_g":41.5,"filament_jobs":2},
 "printers":[{"printer":"workbench","jobs":3,"done":2, "...":"same fields as total"}]}
```

`jobs` counts finished jobs of any outcome; bed-clear acknowledgements are counted only
in `bed_clears`. `ran` counts jobs with a recorded Start attempt; it is not proof of delivery or success.
`success_rate` is `done / ran` (null when `ran` is 0). `total_seconds` sums `duration_seconds` over the `timed_jobs`
that have one, and `average_seconds` is their mean (null when none). `last_finished_at`
is the latest `ended_at` among jobs (null when none). Printers are sorted by id.
`estimated_filament_g` adds the saved `estimate.filament_g` of jobs with outcome `done`: it
is what the slicer estimated, not a measurement, and null when no job had a value. `filament_jobs` says how many of the
`done` jobs had one. A missing, zero or implausible value (over 1,000,000 g) is not counted.
Jobs with any other outcome used an unknown amount and are left out, so real use can be higher.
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
| `estimated_filament_g` | number or null | Estimated grams for the done jobs that have a value, to the milligram; null when none |
| `filament_jobs` | integer | Done jobs counted in `estimated_filament_g` |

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
| `estimated_filament_g` | number or null | Estimated grams for the done jobs that have a value, to the milligram; null when none |
| `filament_jobs` | integer | Done jobs counted in `estimated_filament_g` |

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
`unresolved_after_restart` means Print lost track of an attempted job around a restart: the
printer answered but the job could not be matched (including a missing expired snapshot), or
the printer still could not be read [seven days after Start](print.md#print-history). A job
that is only out of reach stays pending. A tracked job already marked `stopped` keeps that
outcome and gets a history record even if its snapshot expired.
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
A clear challenge asks about the bed instead, for example
`Have you checked that the bed on Workbench MINI is clear? (idle)`.
Cancelling a job that was never started asks
`Discard the file 'bracket', prepared for Workbench MINI?` and says that it has not been started.
The question names the file and the printer. The live job's id and progress are in `observed`; a job without a
name is told by its id.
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
For cancel, Stop, pause, and resume, progress and detail may advance; live identity, live name,
and optional live file path must still match. The state must match too, except for Stop: the same
job can still be stopped after it goes from heating to printing, or pauses.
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
(the last message includes the safe alert detail). A Stop review with no live job to name
returns 409 with `"sent": false` and one of
`No print job is running on this printer. Nothing was sent.`,
`This printer does not say which job is running, if any. Nothing was sent; if it is printing, stop it with its own controls.`, or
`The printer is offline, so Print cannot read whether a job is running. Nothing was sent; stop it with the printer's own controls.`
Obtain a new challenge and confirmation;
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

Upload bodies are 3MF, STL, G-code, or multipart, not JSON. Unknown raw-upload query fields return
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
Without a password, a `Host` that is not one of the service's own names is refused with 403 and
`Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address.`
Requests without `Host`, `GET /healthz`, and uploads with a slicer's key are not checked.
`Referer`, when sent, is checked like `Origin`. Except for uploads, a POST or DELETE whose body is not
`application/json` is refused with 415 and `Send this request with Content-Type: application/json, or without a body.`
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
| 400 | Missing or malformed fields, interrupted upload or unreadable multipart body, or invalid 3MF, STL, or G-code contents |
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
[the companion guide](print.md#bambu-lab-lan-control-experimental), or `init --read-certificate`;
neither adds an HTTP route.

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

### Not-sent message inventory

For confirmations, printer Pause/Resume/Stop/Clear, job Start/Cancel and queue
confirmation/dispatch, `"sent": false` in the reply is the only proof that nothing was sent.
Never decide from the wording alone. Without it, never repeat Start.
Messages are unchanged. `{name}` placeholders below are runtime substitutions.

#### Something may have been sent: check the printer

These messages can come after a command or a file has already reached the printer. **Look at
the printer and read fresh status before doing anything else. Do not start the print again.**

| Message or template | What may have reached the printer |
|---|---|
| A pause was sent to the printer, but the command that ends the print was not: the pause was not confirmed in time. The pause may still take effect, for example when heating ends. Read fresh status and confirm again, or use the printer's own controls. | The command |
| Cancel reply was lost. Read fresh status to reconcile the job; the command will not be repeated. | The command |
| Dispatch was already attempted. Read the tracked job and reconcile its outcome; never retry automatically. | The command |
| Duet command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command. | The command |
| Duet command reply was lost. Read fresh status to reconcile the job; the command will not be repeated. | The command |
| Duet reported a failed upload. Inspect storage before preparing again. | A file |
| Duet returned an unconfirmed command reply. Read fresh status to reconcile the job; the command will not be repeated. | The command |
| FTPS upload failed and cleanup is not confirmed. Inspect storage and remove the staged file before preparing again. No print was started. | A file |
| FTPS upload stopped making progress. No print was started. | A file |
| Live file changed while the command was pending. Read fresh status to reconcile the job. | The command |
| Live job changed while Stop was pending. Read fresh status. | The command |
| Live job changed while the command was pending. Read fresh status. | The command |
| Moonraker command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command. | The command |
| Moonraker refused the command. Read fresh status before another action. | The command |
| Moonraker upload validation failed. Inspect storage before starting. | A file |
| OctoPrint command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command. | The command |
| OctoPrint refused the command. Read fresh status before another action. | The command |
| OctoPrint upload failed and remote cleanup is unconfirmed. Inspect storage and remove the staged file before preparing again. | A file |
| OctoPrint upload validation failed. Read status and inspect storage. | A file |
| Pause before Stop is not confirmed. Stop was not sent; read fresh status before another action. | The command |
| Printer refused Start. Read status to reconcile the job. Start will not be repeated. | The command |
| Printer refused Stop. Read fresh status before another action. | The command |
| Printer refused the job command. Read status before another action. | The command |
| Printer refused the upload. Check storage before preparing again. | A file |
| PrusaLink command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command. | The command |
| Queueing the job is not confirmed. Read status to reconcile the intended file and job. Start will not be repeated. | The command |
| Removing the queued job is not confirmed. Read fresh status before another action. | The command |
| Repetier-Server command is not confirmed after waiting. Read fresh status to reconcile the pending outcome; do not repeat the command. | The command |
| Repetier-Server refused the request. Read fresh status before another action. | The command |
| Repetier-Server refused the upload. Inspect its model list before preparing again. | A file |
| Repetier-Server reported a failed upload. Inspect its model list before preparing again. | A file |
| Selected file differs from the reviewed upload. Read status and review selection before starting. | A file |
| Start is not confirmed. Read status to reconcile the job. | The command |
| Start was already attempted or cancelled. Read status; do not repeat Start. | The command |
| Start was already attempted. Check printer status to see whether the job started; do not repeat Start. | The command |
| Start was already attempted. Read status to reconcile it; Start will not be repeated. | The command |
| Stop is not confirmed after waiting. Read fresh status; do not repeat the command. | The command |
| The command send was not confirmed. It may have reached the printer and will not be resent; read fresh status. | The command |
| The connection failed while sending the command. It may have reached the printer and will not be resent; read fresh status. | The command |
| The Duet session expired before the command was accepted. It was not resent; read fresh status before another action. | The command |
| The job completed before Stop was confirmed. Read fresh status. | The command |
| The job ended while the command was pending. Read fresh status. | The command |
| The queued job started while its removal was pending. Read fresh status before another action. | The command |
| The reply to Start was lost. Check printer status to see whether the job started; do not repeat Start. | The command |
| Upload failed and cleanup is not confirmed. Inspect printer storage and remove the staged file before preparing again. No print was started. | A file |
| Upload failed and remote cleanup is not confirmed. Inspect Duet storage and remove the staged file before preparing again. | A file |
| Upload failed and remote cleanup is not confirmed. Inspect Moonraker storage and remove the staged file before preparing again. | A file |
| Upload failed and remote cleanup is not confirmed. Inspect the Repetier-Server model list and remove the staged model before preparing again. | A file |
| Uploaded file size differs from the prepared bytes. No print was started. | A file |

#### Refused, usually before sending

The second column says what the message tells you:

- **Nothing was sent**: Print uses this message only when nothing reached the printer.
- **Check `sent`**: nothing was sent only if the reply has `"sent": false`. Without it, treat the
  outcome as uncertain and check the printer first. Some of these messages are shared with
  routes that send nothing, or can come after sending.

The SolidCraft Print panel shows the service message first. When nothing was sent and the message
does not say so, it adds “Nothing happened at the printer.”

| Message or template | What it tells you |
|---|---|
| A plate can only be chosen for a sliced 3MF. Leave out --plate. | Nothing was sent |
| The sliced 3MF repeats a plate. Export it again. | Nothing was sent |
| Printer is not configured. Choose an id from the configuration file. | Nothing was sent |
| Printer {id} has invalid file_setup settings. Set a positive nozzle diameter up to 10 mm, up to 64 plain filament types, and a plain firmware flavor; nozzle_diameter settings must agree. | Nothing was sent |
| A plate can only be chosen for an already sliced 3MF on a Bambu printer. Leave out the plate number. | Check `sent` |
| Bambu connection unavailable before the command was sent. Read fresh status and confirm again. | Nothing was sent |
| Bambu control is disabled. Set lan_control = true only after confirming LAN/Developer Mode allows control. | Nothing was sent |
| Cannot build the Bambu command. Review the start profile. | Nothing was sent |
| Cannot connect to proxy. Check proxy availability and configuration. | Check `sent` |
| Cannot connect to the printer. Nothing was sent; read fresh status and confirm again. | Nothing was sent |
| Cannot read history-pending.json. Check the private data folder and restore a valid backup. | Check `sent` |
| Cannot read sliced 3MF metadata. | Check `sent` |
| Cannot read sliced filament settings. Prepare again. | Check `sent` |
| Cannot read sliced settings. Prepare again. | Check `sent` |
| Cannot read the Cura definition or settings files. Check slicer.definition and slicer.settings, then prepare and review again. | Check `sent` |
| Cannot read the FTPS reply. Check printer compatibility. | Check `sent` |
| Cannot read the printer. Nothing was sent; read fresh status and confirm again. | Nothing was sent |
| Cannot verify proxy TLS. Install a trusted proxy certificate and check the proxy hostname. | Check `sent` |
| Cannot verify the PrusaLink HTTPS connection. Check the certificate trust and hostname. | Check `sent` |
| Cannot verify the sliced nozzle diameter. Use a single-nozzle PrusaSlicer profile. | Check `sent` |
| Cannot verify the sliced nozzle diameters. Export text G-code with its settings comments. | Check `sent` |
| Check printer credentials. | Check `sent` |
| Check the HTTPS hostname. | Check `sent` |
| Choose a sliced 3MF archive. | Check `sent` |
| Choose this entry's current proposed printer and confirm again. | Check `sent` |
| Connected, but the printer has not answered the SACP module-info request. Snapmaker has not published how J1 and Artisan printers pair with network clients, so Print cannot complete a pairing step; check the touchscreen for a connection request. | Check `sent` |
| Connecting to the Snapmaker printer. | Check `sent` |
| Controller firmware information is missing. Read fresh status and review the printer. | Check `sent` |
| Cura definition or settings files changed during slicing. Prepare again. | Check `sent` |
| Cura profile names are not supported yet. Remove printer, print and filament profile names and use slicer.definition and slicer.settings. | Check `sent` |
| CuraEngine did not write the nozzle diameter, so it cannot be checked. Add the comment line ; nozzle_diameter = 0.4, with the size in machine_nozzle_size, to machine_start_gcode in the Cura files. Then prepare again. | Check `sent` |
| Duet does not report its nozzle diameter. Check the installed nozzle and set nozzle_diameter for this printer before preparing. | Check `sent` |
| Duet has no free sessions. Close another connected client or wait for its session to expire, then read status again. | Check `sent` |
| Elegoo Centauri control is not supported yet. Use the printer's screen or Elegoo's software. | Check `sent` |
| Elegoo Centauri printers are monitoring only. There is no published control contract for them, so Print never uploads, starts, pauses, resumes, or stops a job on them. Use the printer's screen or Elegoo's software. | Nothing was sent |
| Elegoo connection lost. Reconnecting; status is not fresh until a new report arrives. | Check `sent` |
| Elegoo connection unavailable before the command was sent. Read fresh status and confirm again. | Nothing was sent |
| Elegoo connection unavailable. Check the printer's host, port, and network. | Check `sent` |
| Elegoo status is stale. Wait for fresh reports. | Check `sent` |
| Every copy left in the queue may have been started. Read its tracked job, then remove it by its id alone. | Check `sent` |
| Flatpak could not start OrcaSlicer. Prepare the job again. | Check `sent` |
| FTPS data TLS could not be verified. No print was started. | Check `sent` |
| FTPS data TLS did not resume the control session. No file bytes were sent. | Check `sent` |
| FTPS reply is too long. Check printer compatibility. | Check `sent` |
| FTPS TLS identity could not be verified. Check this printer's CA or fingerprint. | Check `sent` |
| Invalid proxy reply. Check proxy configuration. | Check `sent` |
| Job storage has no room for these copies. Remove queue entries or ask for fewer copies. | Check `sent` |
| Job storage is full or this id is already in use. | Check `sent` |
| Live Bambu execution changed or telemetry is unavailable. Read fresh status and confirm again. | Nothing was sent |
| Live file identity is missing. Read fresh status. | Nothing was sent |
| Live file path is missing. Read fresh status before Stop. | Nothing was sent |
| Machine configuration changed during upload. Prepare and review again. | Check `sent` |
| Machine configuration is missing. Review the printer before preparing. | Check `sent` |
| Machine configuration or resume macros changed. Review the printer before resuming. | Nothing was sent |
| Machine identity, firmware, build volume, or nozzle information is missing. Review the printer configuration. | Check `sent` |
| Machine identity, firmware, build volume, or tool information is missing. Review the printer configuration. | Check `sent` |
| Machine identity, firmware, build volume, or tooling changed. Prepare and review again. | Check `sent` |
| Machine identity, firmware, or tooling changed during upload. Prepare and review again. | Check `sent` |
| Machine identity, firmware, or tooling changed. Prepare and review the job again. | Check `sent` |
| Map every filament with ams_mapping before starting. | Check `sent` |
| Material slot assignments are not supported yet. Use a commissioned single-material printer. | Check `sent` |
| Material slot assignments are unresolved. Use a reviewed single-extruder printer. | Check `sent` |
| Material slot assignments are unresolved. Use a reviewed single-tool Duet printer. | Check `sent` |
| Moonraker readiness is unknown or the printer is busy. Restore Klippy ready status before starting. | Check `sent` |
| No available writable storage matches the configuration. Check printer storage and the storage setting. | Check `sent` |
| No live job is reported. Read status to reconcile it. | Nothing was sent |
| No matching live job for this command or readiness is unknown. Read fresh status to reconcile the printer. | Nothing was sent |
| No matching live job for this command. Read status to reconcile the printer. | Nothing was sent |
| No matching live job or readiness is unknown. Read fresh status to reconcile the printer. | Nothing was sent |
| No matching tracked job. Read status to reconcile the printer. | Nothing was sent |
| No print job is running on this printer. Nothing was sent. | Nothing was sent |
| No part fits completely inside the print volume. Choose a smaller model, or a printer profile for a larger printer. In a project with several plates, delete the plates whose parts do not fit. | Check `sent` |
| No printing module is installed, so this machine is not a printer right now. | Check `sent` |
| Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again. | Nothing was sent |
| OctoPrint connection, build volume, nozzle, or server version is missing. Review its configuration. | Check `sent` |
| OctoPrint connection, version, build volume, or tooling changed. Prepare and review again. | Check `sent` |
| OctoPrint machine profile or connection changed during upload. Prepare and review again. | Check `sent` |
| OctoPrint machine profile or connection changed. Prepare and review again. | Check `sent` |
| OctoPrint printer identity is missing. Review its connection and profile. | Check `sent` |
| OctoPrint printer profile is missing. Review its configuration. | Check `sent` |
| OctoPrint readiness is unknown, busy, or the serial connection is disconnected. Read fresh status and resolve the printer problem. | Check `sent` |
| OctoPrint staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage. | Check `sent` |
| Only a job that was never started can be copied. Prepare a new job. | Check `sent` |
| OrcaSlicer cannot read the job folder. A Flatpak sees your home folder but not the system's temporary folder: set --data-dir to a folder in your home folder. | Check `sent` |
| OrcaSlicer needs G92 E0 in the printer profile's before-layer-change G-code. Add it in OrcaSlicer and save the profile. | Check `sent` |
| Pause and resume act on a job this companion started, and Print never starts resin jobs. Pause or resume on the printer, or use Stop. | Check `sent` |
| Plate tool selection exceeds its filament metadata. Prepare and review again. | Check `sent` |
| Prepare and review the original job again. | Check `sent` |
| Prepared 3MF changed. Prepare and review again. | Check `sent` |
| Prepared file changed. Prepare and review the job again. | Check `sent` |
| Prepared file or printer changed. Prepare and review again. | Check `sent` |
| Print can send only Stop to Elegoo resin printers. Pause or resume on the printer. | Check `sent` |
| Print can Stop only jobs it started on Repetier-Server. Stop other jobs in Repetier-Server. | Check `sent` |
| Print did not start this job, so it cannot pause or resume it. Use Stop. | Nothing was sent |
| Print slices FDM G-code only, and resin printers need CTB or GOO files from a resin slicer. Send resin jobs from that slicer or the printer, then monitor or Stop them here. | Check `sent` |
| Printer authentication algorithm is not supported yet. Choose a supported printer authentication method. | Check `sent` |
| Printer authentication challenge is missing. Read status again. | Check `sent` |
| Printer authentication details are missing. Check printer compatibility and read status again. | Check `sent` |
| Printer authentication failed. Nothing was sent; check its configured credentials. | Nothing was sent |
| Printer authentication protection is not supported yet. Choose a supported printer authentication method. | Check `sent` |
| Printer control capability is missing. Review the installed pause and cancel macros. | Nothing was sent |
| Printer does not support the required PUT upload API. Update PrusaLink before preparing again. | Check `sent` |
| Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname. | Check `sent` |
| Printer identity is unknown. Read fresh status before Stop. | Nothing was sent |
| Printer is not idle and ready. Read status and resolve active work or attention before starting. | Check `sent` |
| Printer is not printing. Read fresh status. | Nothing was sent |
| Printer job changed while reading status. Read status again. | Check `sent` |
| Printer model, tooling, material, or plate profiles changed. Prepare and review again. | Check `sent` |
| Printer nozzle diameter is unknown or invalid. Set nozzle_diameter to the installed size when the printer does not report it. | Check `sent` |
| Printer nozzle diameter is unknown. Check the selected printer profile before preparing again. | Check `sent` |
| Printer profiles changed. Prepare and review again. | Check `sent` |
| Printer readiness is unknown or attention is required. Read fresh status before resuming. | Nothing was sent |
| Printer readiness is unknown or this transition is unavailable. Read fresh status. | Nothing was sent |
| Printer refused the FTPS operation. Check storage, LAN control permission, and printer compatibility. | Check `sent` |
| Printer requires authentication. Check printer credentials. | Check `sent` |
| Printer serial or firmware is missing. Check PrusaLink setup and update its firmware before preparing again. | Check `sent` |
| Printer storage is ambiguous. Set storage to one available writable storage path name. | Check `sent` |
| Printer storage is unavailable. Read storage again. | Check `sent` |
| Printer storage path is not supported. Check printer storage. | Check `sent` |
| Proxy cannot reach the printer. Check printer availability. | Check `sent` |
| Proxy connection failed. Check proxy availability. | Check `sent` |
| Proxy connection timed out. Check proxy availability. | Check `sent` |
| Proxy refused the tunnel. Check proxy access rules. | Check `sent` |
| Proxy refused the tunnel. Check proxy configuration. | Check `sent` |
| Proxy reply failed. Check proxy availability. | Check `sent` |
| Proxy reply is too large. Check proxy configuration. | Check `sent` |
| Proxy requires authentication. Check proxy credentials. | Check `sent` |
| Queue a prepared, ready service job. | Check `sent` |
| Reading the saved jobs takes too long. Check the disk with the private data folder. | Check `sent` |
| Some parts may not fit on the bed of the printer preset, or may be too thin to print. Move the parts closer together, print them separately, or choose a larger printer. | Check `sent` |
| Someone already tried to start or cancel this job, so it cannot be queued. Check the printer. If you need another part, add the file again. | Check `sent` |
| Repetier-Server documents no pause command and reports no paused state. Pause the job in Repetier-Server. | Check `sent` |
| Repetier-Server does not report a nozzle diameter. Check the installed nozzle and set nozzle_diameter for this printer before preparing. | Check `sent` |
| Repetier-Server printer configuration lists no extruders. Review the printer configuration. | Check `sent` |
| Repetier-Server reports no paused state, so a paused job cannot be verified. Resume the job in Repetier-Server. | Check `sent` |
| Repetier-Server reports too little free disk space for this G-code. Free space on the server, then start again. | Check `sent` |
| Repetier-Server returned another printer's configuration. Check slug. | Check `sent` |
| Repetier-Server's stopJob cannot name the job it stops, so Stop is available only for a job this companion started. Stop other jobs in Repetier-Server. | Check `sent` |
| Request a queue confirmation before dispatch. | Check `sent` |
| Resin job preparation and Start are not supported yet. Send jobs from a resin slicer or the printer; monitor or Stop them here. | Check `sent` |
| Resume behaviour has not been commissioned. Review the printer macros and set resume_commissioned before resuming. | Check `sent` |
| Review the printer configuration and commission resume before resuming. | Nothing was sent |
| Server version, firmware, or build volume is missing. Review the Repetier-Server printer configuration. | Check `sent` |
| Server, machine configuration, build volume, or tooling changed. Prepare and review again. | Check `sent` |
| Set the nozzle diameter in millimetres, greater than 0 and at most 10. | Check `sent` |
| Sliced 3MF has too many entries. | Check `sent` |
| Sliced 3MF metadata exceeds the size limit. | Check `sent` |
| Sliced 3MF metadata is missing. Prepare and review it again. | Check `sent` |
| Sliced filament list is unknown. Prepare again. | Check `sent` |
| Sliced filament list is unknown. Prepare with filament_type metadata before starting. | Check `sent` |
| Sliced G-code changes tools with ACTIVATE_EXTRUDER, which cannot be checked. Slice with T tool commands. | Check `sent` |
| Sliced G-code selects an unknown tool. Slice for an installed tool. | Check `sent` |
| Sliced G-code selects no tool. Slice with a Snapmaker U1 profile that selects the print tool. | Check `sent` |
| Sliced nozzle diameter is missing. Export PrusaSlicer text G-code with its settings comments. | Check `sent` |
| Sliced nozzle diameter is missing. Export text G-code with its settings comments. | Check `sent` |
| Sliced nozzle diameter is missing. Prepare with nozzle_diameter metadata. | Check `sent` |
| Sliced nozzle settings are ambiguous. Prepare a single-nozzle profile. | Check `sent` |
| Sliced nozzle settings disagree. Prepare and review again. | Check `sent` |
| Snapmaker 2.0 control is not supported yet. Use the touchscreen or Snapmaker Luban. | Check `sent` |
| Snapmaker 2.0 printers are monitoring only. Snapmaker has not published an HTTP contract for uploading, starting, pausing, resuming, or stopping a job on them, only connect, status, and disconnect, so Print never sends one. Use the touchscreen or Snapmaker Luban. | Nothing was sent |
| Snapmaker connection lost. Reconnecting; status is not fresh until a new reply arrives. | Check `sent` |
| Snapmaker connection unavailable. Check the printer's host, port, and network, then read status again. | Check `sent` |
| Snapmaker connection unavailable. Check the printer's host, port, and network. | Check `sent` |
| Snapmaker did not confirm the connection in time, so Print kept no connection. Approve the request on the touchscreen when it appears, then retry by reading status again. | Check `sent` |
| Snapmaker has not published the print state, so Print never reports idle or printing. | Check `sent` |
| Snapmaker has published only IDLE, so Print does not recognise this status. Check the printer. | Check `sent` |
| Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban. | Check `sent` |
| Snapmaker J1 and Artisan printers are monitoring only. Snapmaker has not published the SACP commands for 3D printing, so Print never uploads, starts, pauses, resumes, or stops a job on them. Use the touchscreen or Snapmaker Luban. | Nothing was sent |
| Snapmaker status is stale. Wait for fresh replies. | Check `sent` |
| Snapmaker status is stale. Wait for fresh status. | Check `sent` |
| Staging file already exists or storage cannot be checked. Prepare a new job after inspecting storage. | Check `sent` |
| Staging file already exists. Prepare a new job after inspecting storage. | Check `sent` |
| Staging model already exists. Prepare a new job after inspecting the Repetier-Server model list. | Check `sent` |
| Start configuration changed. Prepare and review again. | Check `sent` |
| Stop is not supported yet for this printer. Use the printer controls. | Nothing was sent |
| Storage has insufficient or unknown free space. Check printer storage. | Check `sent` |
| Stored file identity differs from the tracked job. Read fresh status. | Check `sent` |
| The G-code has a lone carriage return or another unusual line break inside a line, so its tool and nozzle settings cannot be checked for certain. Slice or export the file again with normal line endings. | Check `sent` |
| The G-code has a tool command that cannot be read, such as a T with no number or with extra characters. Slice the file again with plain T tool commands. | Check `sent` |
| The active toolhead is unknown. Read fresh status and review the printer. | Check `sent` |
| The Cura definition and settings files exceed 256 files or 64 MiB with their inherited definitions. Use smaller files, then prepare and review again. | Check `sent` |
| The file names a printer model longer than 128 bytes, so it cannot be compared with this printer's. Slice the file again for this printer. | Check `sent` |
| The installed head is not a printing head, so this machine is not a printer right now. | Check `sent` |
| The job is already in that state. Read fresh status before another action. | Nothing was sent |
| The live job changed. Confirm Stop again. | Nothing was sent |
| The live job changed. Read fresh status and confirm Stop again. | Nothing was sent |
| The live job differs from the reviewed job or readiness is unknown. Read fresh status. | Nothing was sent |
| The live job differs from the reviewed job. Read fresh status and confirm again. | Nothing was sent |
| The model does not fit on the bed of the printer preset. Make it smaller, move it onto the bed in the slicer, or choose a larger printer. | Check `sent` |
| The print profile is not made for this printer profile. Choose one that is; `dutchman-print profiles --kind print` lists the names. | Check `sent` |
| The printer changed since you confirmed. Ask for a new confirmation. | Check `sent` |
| The printer connection changed after you confirmed. Nothing was sent; read fresh status and confirm again. | Nothing was sent |
| The printer connection was lost before the command was sent. It was not sent; read fresh status. | Nothing was sent |
| The printer did not accept the sign-in. Nothing was sent; check its access key, then confirm again. | Nothing was sent |
| The printer has no active job. Read fresh status before another action. | Nothing was sent |
| The printer is busy or its readiness is unknown. Check printer status before starting. | Check `sent` |
| The file has no nozzle diameter, so it cannot be checked. In the slicer's start G-code, add the comment line ; nozzle_diameter = 0.4, with the size the file is sliced for. Then export the file again. | Check `sent` |
| The printer is already cancelling this print. Nothing was sent; if it does not stop, use the printer's own controls. | Nothing was sent |
| The printer is copying a file, not printing. Nothing was sent; cancel the transfer in OctoPrint if you need to. | Nothing was sent |
| The printer is offline, so Print cannot read whether a job is running. Nothing was sent; stop it with the printer's own controls. | Nothing was sent |
| The printer reports a different mainboard than mainboard_id. Check the configured host. | Check `sent` |
| The proposed printer changed. Ask for a new queue confirmation. | Check `sent` |
| The right-aligned-five convention supports at most four filaments and slots 0–3. | Check `sent` |
| The printer is simulating this file, not printing it. Nothing was sent; end the simulation with the printer's own controls. | Nothing was sent |
| The printer is starting up. Nothing was sent; read fresh status when it is ready, or use the printer's own controls. | Nothing was sent |
| The printer is updating its firmware. Nothing was sent; let the update finish, then read fresh status. | Nothing was sent |
| The running job could not be identified. Read fresh status before Stop. | Nothing was sent |
| The service restarted. Ask for a new confirmation. | Check `sent` |
| The simulated {action} was not sent. Read fresh status before another action. | Nothing was sent |
| The sliced filament material could not be read. Prepare again. | Check `sent` |
| The sliced nozzle setting could not be read. Prepare again. | Check `sent` |
| The slicer cannot open Print's job folder. A Flatpak or Snap slicer sees only some folders: set --data-dir to a folder below your home folder. | Check `sent` |
| The slicer cannot read its data folder. Finish the slicer's setup, or set slicer.datadir to its data folder. A Flatpak or Snap slicer may not be allowed to open that folder. | Check `sent` |
| The slicer cannot read the model. It may be damaged or empty: export it again. | Check `sent` |
| The slicer crashed on parts that touch or overlap. Join them in the CAD program, or export them as one STL. | Check `sent` |
| The slicer crashed. Open the model in the slicer to see what it says, or export it again as one STL. | Check `sent` |
| The slicer does not have a preset, or the presets do not fit together. Run `dutchman-print profiles` to list the names, and choose print and filament presets made for the printer preset. | Check `sent` |
| The slicer found nothing to print in the model. It may be flat, or several meters away from the origin: move it to the origin in the CAD program and export it again. | Check `sent` |
| The Snapmaker connect reply carried no usable token. Read status again to retry. | Check `sent` |
| The Snapmaker printer no longer accepts this connection. Read status again to request a new one, then approve it on the touchscreen. | Check `sent` |
| The Snapmaker printer refused the connection request. Check the touchscreen, then read status again. | Check `sent` |
| The tracked job changed. Read fresh status before another action. | Nothing was sent |
| The uploaded file differs from the reviewed file. Check its stored name, location, type, and size. | Check `sent` |
| The uploaded file differs from the reviewed file. Prepare and review the job again. | Check `sent` |
| This 3MF is a project that is not sliced yet, so it has no plate to choose. Leave out the plate number, or export a sliced .gcode.3mf file from the slicer. | Check `sent` |
| This confirmation is no longer available. Ask for a new confirmation. | Check `sent` |
| This entry is already reviewed for another printer. Remove it and queue the original job again. | Check `sent` |
| This file has no part to print. Add one, or switch one on, and save the file again. | Check `sent` |
| This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer. Set the target to the printer it was added for, or add the other printer's own file with that printer. | Check `sent` |
| Print cannot tell whether printers {source} and {target} are identical: the {what} of printer {id} is not known. {fix} Or queue the file for printer {source}. | Check `sent` |
| Printers {source} and {target} are not identical: their {what} differs. {fix} Or queue the file for printer {source}. | Check `sent` |
| Print cannot read the setup of printer {source}, which the file was added for, so it cannot compare printer {target} with it. Check that printer {source} is on and reachable, or queue the file for it. | Check `sent` |
| The file names more than one plate type, so Print cannot tell which plate printer {target} needs. Slice the file for one plate type. | Check `sent` |
| The file is sliced for the plate type {plate}, and the configuration does not say that printer {target} has it. Put that plate on the printer and set plate_type = {plate} for it in the configuration file. | Check `sent` |
| This is not text G-code. Binary G-code (.bgcode) is not supported yet, because Print cannot read its commands to check them. In PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file. | Check `sent` |
| This is not text G-code. It is binary G-code (.bgcode). For a PrusaLink printer, name the file .bgcode, or send it as application/x-bgcode. Other printers do not take binary G-code yet: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file. | Check `sent` |
| Print could not check this binary G-code (.bgcode) file: {reason}. Slice it again, or export text G-code: in PrusaSlicer, open Preferences, turn off \"Use binary G-code when the printer supports it\", slice again, and export the .gcode file. | Check `sent` |
| A binary G-code file over 200 MiB is not supported yet. Slice a smaller job. | Check `sent` |
| This file is already sliced, so a slicer profile does not apply to it. Leave out the profile. | Check `sent` |
| This file is already sliced, so it can only go to the printer it was added for. Choose that printer. | Check `sent` |
| This file is already sliced, so slicer presets do not apply to it. Leave out the printer, print, and filament profiles, or choose a .3mf or .stl model. | Check `sent` |
| Line {line} of the G-code extrudes at {axis} {position} mm, but this printer's build volume {starts or ends} at {axis} {limit} mm, so the file was not prepared. Slice it with a profile for this printer. If the printer can print there, correct build_volume or build_volume_origin for printer {id} in the configuration file, restart Print, and add the file again. | Check `sent` |
| This file is sliced for the printer model {name}, but printer {id} is configured as model {configured}, so it was not prepared. Slice the file for this printer. If they are the same machine, set this line for that printer in the configuration file, restart Print, and add the file again: sliced_for = [{line}] | Check `sent` |
| This job has already ended. Read fresh status before another action. | Nothing was sent |
| This job is already queued. | Check `sent` |
| This printer does not say which job is running, if any. Nothing was sent; if it is printing, stop it with its own controls. | Nothing was sent |
| This printer does not support this action. Choose a supported control. | Check `sent` |
| This printer does not support {action}. Choose a supported control. | Nothing was sent |
| This sliced 3MF has several sliced plates, and Print does not guess which to print. Choose one with --plate or the plate field: {plates}. | Check `sent` |
| Toolhead configuration is incomplete. Review the printer's extruder settings. | Check `sent` |
| Uploaded file differs from the reviewed name or size. Prepare again. | Check `sent` |
| Uploaded file metadata differs from the reviewed name or size. Prepare again. | Check `sent` |
| Uploaded model differs from the reviewed name or size. Prepare again. | Check `sent` |
| Use a sliced .gcode.3mf basename and at most 200 MiB of prepared bytes. | Check `sent` |
| Use a whole number from 1 in the plate field, such as 2. | Check `sent` |
| Use plain filament names of at most 128 bytes. | Check `sent` |
| Use text G-code. Binary G-code support is not established for this printer. | Check `sent` |
| The G-code has a character that is not plain ASCII text on line {line}, outside a comment, which is not supported yet. Only comments after a ';' and the object names that slicers write can have such characters, not other commands or printer messages such as M117. Remove it from the slicer's custom G-code or preset names, then slice or export the file again. | Check `sent` |
| The G-code has a control or line break character on line {line} that is not supported yet. Remove it from the slicer's custom G-code, notes, or preset names, then slice or export the file again. | Check `sent` |
| Use text plate G-code in the sliced 3MF. | Check `sent` |
| Use the staged .gcode.3mf basename for cleanup. | Check `sent` |
| Waiting for a Snapmaker SACP reply. | Check `sent` |
| Waiting for approval. Tap Confirm on the Snapmaker touchscreen to allow this connection. | Check `sent` |
| The inspection limit was reached. Export a smaller file and try again. | Nothing was sent |
| Send this request with Content-Type: application/json, or without a body. | Nothing was sent |
| Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address. | Nothing was sent |
| Waiting for fresh Elegoo status. | Check `sent` |


### Inspection report fields

Command-line JSON and `POST /api/v1/inspect` use the same report. The HTTP route
accepts text only and has no printer or plate selection. Optional fields are
omitted when unknown. Command-line `--for` only reads the selected configuration;
it neither reads printer status nor creates a job or a confirmation.

| Field | Type | Meaning |
|---|---|---|
| `settings` | object | Raw slicer comments and, for a 3MF, missing values from project settings; `selected_plate` names the chosen plate |
| `plates` | string array | Available sliced plate entry paths; empty for plain or binary G-code |
| `preview_present` | boolean | Whether a preview was declared or decoded |
| `lines` | integer | Number of G-code lines read |
| `layer_count` | integer | Layer markers encountered |
| `extruded_min`, `extruded_max` | array or null | XYZ bounds of positive extrusion, including supported arc bulges |
| `highest_speed_mm_s` | number | Highest declared feed rate in mm/s |
| `acceleration` | number or null | Last acceleration setting |
| `travel_mm` | number | Distance without positive extrusion, including supported arcs |
| `distance_mm` | number | Total modeled linear and arc distance, including extruding moves |
| `extrusion_mm` | number | Positive filament E changes, including arcs |
| `estimated_motion_seconds` | number | Modeled distance divided by feed rate; excludes unsupported moves, acceleration, heating and pauses |
| `events` | object array | `line`, `layer`, elapsed motion `seconds`, and `command` for pauses and tool changes |
| `warnings` | object array | First `line`, occurrence `count`, and `message` |
| `start_commands`, `end_commands` | string array | First and last 16 command lines |
| `limitations` | string array | Limits on interpretation, including that inspection is not permission to print |
| `summary` | object | Optional normalized metadata declared by the file; fields below |
| `compatibility` | object | Optional offline comparison from command-line `--for`; fields below |

### Inspection summary fields

| Field | Type | Meaning |
|---|---|---|
| `slicer` | string | Optional declared slicer name |
| `slicer_version` | string | Optional version from the generator declaration |
| `materials` | object array | Optional per-material entries with `material`, optional `length_mm`, and optional `weight_g`; a total for several materials is not apportioned |
| `layer_height_mm` | number | Optional declared layer height |
| `first_layer_height_mm` | number | Optional declared numeric first-layer height; percentage values remain in `settings` |
| `objects` | string array | Optional declared object names, at most 64 |
| `slicer_seconds` | integer | Optional slicer time, independent of `estimated_motion_seconds` |

### Inspection compatibility fields

| Field | Type | Meaning |
|---|---|---|
| `printer` | string | Configured printer id |
| `checks` | object array | Build volume, nozzle diameter, filament count, material, firmware flavor and file kind checks |
| `checks[].point` | string | What is compared |
| `checks[].status` | string | `fits`, `doesn't fit`, or `unknown`; never authorizes printing |
| `checks[].line` | integer | Optional conflicting or observed G-code line; container and project-setting checks have no G-code line |
| `checks[].detail` | string | Explanation, configuration advice, or how to export the missing file setting |

Build-volume and file-kind checks reuse preparation checks. Optional configured
`printers.file_setup` facts are only for this comparison and change nothing in preparation.
Missing facts never bypass existing preparation, live tooling or Start checks.
A later matching setting cannot hide an earlier conflicting setting.
See [inspection in the guide](print.md#look-into-a-print-file) for configuration,
plate selection, arc support, caps, and the plain-text equivalents.

### Inspection comparison fields

Two-file command-line comparisons use the same content in text and JSON:

| Field | Type | Meaning |
|---|---|---|
| report field names | object | Existing changed report fields, each with `a` and `b`; lists or maps over 20 items are capped and gain `a_count`/`a_omitted` or `b_count`/`b_omitted` |
| `changes` | object array | Up to 20 differing facts, each with `setting` (for example `settings.layer_height`), `a`, and `b` |
| `count` | integer | Total differing facts |
| `omitted` | integer | Differences left out after the first 20 |
| `changes[].a`, `changes[].b` | any | File values, or null when absent; lists longer than 20 use an object with `items`, `count`, and `omitted` |

Inspection sends no machine action, including on refusal. Its refusal inventory:

| Message | Next step |
|---|---|
| The inspection limit was reached. Export a smaller file and try again. | Reduce the input or its metadata, warnings or events |
| Inspection took too long. Export a smaller file and try again. | Reduce the input; scanning checks a 120-second deadline every 10,000 lines |
| Inspection is busy. Try again later. | Retry after the current inspection finishes |
| Inspection failed. Try a smaller file. | Reduce the input and retry |
| The print file is empty. Export it again. | Supply a nonempty export |
| Inch units are not supported yet. Export in millimeters. | Export millimeter G-code |
| The G-code is not UTF-8 text. Export the file again. | Export plain UTF-8 G-code |
| Cannot read a command. Export the file again. | Export plain UTF-8 G-code |
| Cannot read the print file. Check the file and try again. | Check the input |
| Cannot open the print file. Check its path and permissions. | Correct the path or permissions |
| Cannot read the file size. | Check the file permissions |
| Cannot read binary G-code. | Export the binary file again |
| Cannot read the 3MF archive. Export it again. | Export the archive again |
| Cannot read a 3MF entry. | Export the archive again |
| No sliced plate found. | Export a sliced plate |
| Cannot read the sliced plate. | Export the archive again |
| Use a .gcode, .bgcode or sliced .3mf file. | Choose one of those formats |
