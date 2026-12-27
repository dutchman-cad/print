# Print job API version 1

This is an open HTTP protocol for preparing 3MF, STL, and already sliced print jobs and controlling their execution.
Any server can implement it; it does not require Dutchman or a particular printer backend.
SolidCraft's host and standalone clients can use the same protocol. All paths below are
relative to the server's base URL. JSON uses UTF-8 and `Content-Type: application/json`.

This unreleased v1 contract requires server-issued confirmations.
Version 1 routes begin with `/api/v1`. Within v1, fields may only be added; new request fields must be optional.
Existing fields, types, meanings, and routes remain compatible. Clients ignore unknown
response fields. Breaking changes require a new path version such as `/api/v2`.

## Start for programmers

Use [openapi.json](openapi.json) (OpenAPI 3.1) for route, parameter, body and response
schemas, including implicit HEAD routes (slicer paths refuse HEAD with 404). Start with the [clients and examples](../clients/README.md),
which explain Stop first. Read the printer list, prepare bytes, then show a fresh
confirmation's entire summary before each action. Bed clearance and Start each need
their own review and approval. An uncertain result never authorizes a retry.

Within `/api/v1`, response fields and optional request fields may be added; ignore
unknown response fields and do not parse message text. Existing field types, meanings
and routes remain compatible. Required request fields and other breaking changes
need a new path version. Job ids are opaque and may expire; encode each path segment.
The description records this version's contract, not live backend capabilities; read
`controls` and fresh status. Tests compare route tables and simulated replies with
the description; unobserved optional hardware fields still need hardware verification.

## Routes

| Method and path | Request | Success |
|---|---|---|
| `GET /healthz` | No body | 200, `{"service":"dutchman-print","api":1,"version":"0.1.0"}` for Dutchman Print; optional `last_save_failed_at` (Unix seconds) after a failed state save |
| `GET /` | No body | 200, the read-only [farm page](print.md#farm-page) of Dutchman Print as `text/html`; not part of the job API. 404 when turned off |
| `GET /farm` | No body | The same page as `/` |
| `GET /farm.js` | No body | 200, the farm page's script |
| `GET /farm.css` | No body | 200, the farm page's style sheet |
| `GET /api/v1/care` | Optional `due=true` query | 200, care task list and warning |
| `POST /api/v1/care` | Printer, name, optional hours/days/grams and note JSON | 201, care task |
| `POST /api/v1/care/{id}/done` | JSON object with optional `note` | 200, updated care task |
| `DELETE /api/v1/care/{id}` | No body | 204, task removed |
| `GET /api/v1/care/log` | Required `printer` query | 200, completion array, newest first |
| `GET /api/v1/care/suggest` | Required `printer` query | 200, general habits and ready commands; adds nothing |
| `GET /metrics` | No body; enabled with server.metrics | 200, Prometheus 0.0.4 text; 404 when disabled |
| `GET /api/v1/statistics` | Optional since, until (RFC 3339), by (printer, material, file, weekday, month) | 200, statistics report; read-only local data |
| `GET /api/v1/spools` | No query fields | 200, spool report |
| `POST /api/v1/spools` | `{"name":"Black PLA","material":"PLA","color":"Black","left":750}` | 201, spool report |
| `POST /api/v1/spools/{id}/set` | `{"left":180.5}` | 200, spool report |
| `POST /api/v1/spools/{id}/load` | `{"printer":"workbench","slot":0}` | 200, spool report |
| `POST /api/v1/spools/unload` | `{"printer":"workbench","slot":0}` | 200, spool report |
| `DELETE /api/v1/spools/{id}` | No query fields | 200, spool report |
| `POST /api/v1/history/{id}/again` | Optional JSON `printer`, `copies` (1–100), and `queue` (default false); 4 KiB maximum | 201, new ready job, or new queue-entry array when `queue: true`; never starts printing |
| `GET /api/v1/history` | Optional `printer`, `outcome`, `who`, `since`, `limit`, and `format` (`json` or `csv`) query fields | 200, array of history records, newest first; `text/csv` with `format=csv` |
| `GET /api/v1/history/summary` | Optional `printer` and `since` query fields | 200, per-printer and total job counts, rates, and print times |
| `GET /api/v1/projects` | No body | 200, project summaries with per-part counts; damaged records have an error |
| `POST /api/v1/projects` | JSON `file`, an absolute manifest path on the server | 201, project `id` and `name` |
| `POST /api/v1/projects/check` | JSON `file`, a manifest path on the server | 200, check report including line-numbered issues |
| `GET /api/v1/projects/{id}` | No body | 200, project and part progress with file hashes |
| `DELETE /api/v1/projects/{id}` | No body | 204, hide the project; keep its jobs and accounting |
| `POST /api/v1/projects/{id}/queue` | Optional `part`, `count`, `accept_hashes` JSON | 200, project `id` and `queued` ordinary queue entries |
| `POST /api/v1/projects/{id}/parts/{part}/mark` | JSON `printed` | 200, `id`, `part`, and corrected `printed` |
| `GET /api/v1/printers` | No body | 200, array of printer objects |
| `GET /api/v1/printers/{id}/camera` | No body | 200, first complete JPEG or PNG picture; 404 without camera configuration, 503 without an available picture |
| `GET /api/v1/printers/{id}/check` | No body | 200, read-only checklist report, described below |
| `GET /api/v1/folders` | No body | 200, array of [watched folder](#watched-folders) reports, in config order |
| `GET /api/v1/jobs` | Optional `printer` query field | 200, [prepared jobs that wait](#list-waiting-jobs), newest first |
| `POST /api/v1/jobs` | Raw 3MF, raw STL, raw sliced G-code, or multipart; [plate preparation](#plate-preparation) accepts several model files | 201, prepared job object |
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
{"service":"dutchman-print","api":1,"version":"0.1.0","last_save_failed_at":1700000000}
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


## Projects

Projects track local model files and ordinary queued jobs. They never Start or dispatch.
All routes use the existing authentication, origin checks and error envelope. Request bodies
are limited to 8 KiB. Paths name files on the **server's computer**; there is no remote file
upload in these routes. The service reads project files only inside the `folder` set under
`[projects]` in its config, after following links and `..`, and checks this again at every
read. A file outside gets the same answer as a missing one. Without that setting, add, check
and queue answer 409. File contents and backend addresses are not echoed in errors.
See [the worked example](farm.md#projects) and [the manifest format](print.md#projects).

`POST /api/v1/projects/check` returns `valid` (boolean), `issues` (array of `line`, a
one-based integer, and `message`), and `project` (the resolved specification or null).
An unreadable file or TOML syntax error prevents further checks; valid TOML reports all
semantic problems. `POST /api/v1/projects` saves the resolved specification and initial
SHA-256 hashes. It returns 400 for an invalid manifest, with the first ten problems and their lines in `error`, 409 at the project count limit.
Changes to the source TOML do not mutate a saved project: add it as a new project.
Unknown manifest and saved-state fields are ignored. New request fields remain optional.

`GET /api/v1/projects` returns an array with `id`, `name`, and `parts` (each has
`number` and `counts`, whose fields are below). Removed projects are hidden. A damaged
record returns `id` and `error` in place of its summary; it does not hide other records.
`GET /api/v1/projects/{id}` returns these fields:

### Project fields

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Generated project ID |
| `name` | string | Manifest name |
| `removed` | boolean | Hidden from list and refused for new queue requests |
| `parts` | array | At most 500 part reports, in manifest order |

### Project part fields

| Field | Type | Meaning |
|---|---|---|
| `number` | integer | One-based part number, including each selected plate |
| `file` | string | Resolved absolute local path |
| `count` | integer | Manifest copy count |
| `material` | string | Person's material label; does not override slicer presets |
| `printer` | string | Configured printer ID or `any` |
| `options` | object | Ordinary job options: printer_profile, print_profile, filament_profile, name, plate |
| `note` | string | Person's note |
| `line` | integer | One-based line of the part table in the source manifest |
| `wanted` | integer | Manifest count |
| `printed` | integer | Successful tracked jobs plus the manual correction, minimum zero |
| `printing` | integer | Tracked printing or paused jobs |
| `queued` | integer | Tracked entries waiting for dispatch |
| `failed` | integer | Failed, cancelled, or stopped tracked jobs; none count as printed |
| `missing` | integer | max(0, wanted - printed - printing - queued - unresolved) |
| `unresolved` | integer | Reserved jobs whose outcome cannot be established; never automatically replaced |
| `accepted_hash` | string | SHA-256 of the approved model bytes |
| `current_hash` | string or null | SHA-256 now; null if missing or unreadable |
| `file_problem` | string or null | File problem with a correction |
| `changed` | boolean | Current hash differs or the file cannot be read |
| `old_version_printed` | integer | Successful tracked jobs whose hash differs from current bytes; manual corrections have no revision |
| `jobs` | array | Tracked `job`, `hash`, and `state` for this part |

`POST /api/v1/projects/{id}/queue` prepares missing copies through the same upload
validation, backend preparation, and queue insertion as ordinary jobs. It queues at most
100 copies in a request. `part` selects a one-based part; `count` requires `part`, accepts
1–100, and is capped to that part's missing count. With no selection, all missing parts
must fit the 100-copy request limit; otherwise select parts explicitly. Each copy is a
separate prepared job. A request may fail after queueing earlier copies; read project show
and the queue before continuing. Existing reservations prevent duplicate missing work.
A reservation saved before queue insertion can remain unresolved after interruption;
read and explicitly Cancel its tracked job before asking for a replacement.

A changed file is refused with 409 before new copies are prepared. Review the current hash
and old-version prints in project show, then send `accept_hashes`, an object mapping part
numbers as strings to their exact displayed current hash, for example `{"1":"<64 hex digits>"}`.
An outdated hash is refused; files are checked again immediately before preparation.
A missing file cannot be approved. Jobs already queued retain their prepared bytes and hash;
approval applies to future copies only. No approval ever Starts a job.

`printed` for mark accepts 0–10000000. It sets a durable adjustment relative to the already
known successful jobs; later distinct completions still count once. Corrections do not
turn unresolved jobs into confirmed completions. Only `done` counts automatically, found
by the exact project job ID or its durable printer-specific dispatch binding, never by
filename. Terminal records and corrections survive restart. Progress is reconciled on
reads/queue/mark and every 30 seconds; keep private project backups if a history gap must
be audited. An outcome missing from both retained history and backend state stays unresolved.

Removal hides a project and refuses further queue requests. Its saved record and bindings
remain, including counting for running jobs, and show/mark remain available by ID. No
queued entry is removed, no job is cancelled, and Stop/Cancel do not read project files or
wait on project locks. A damaged project file is isolated from service initialization.
Limits: 100 projects in use, 1000 saved records including removed ones, 500 parts per project, 5000 tracked jobs
per project, 4 MiB per saved project, 1 MiB per TOML, 200 MiB per model, 2 GiB of distinct
model bytes per read operation. Keep archived project backups outside projects/.
File operations use a separate worker permit and 20-second read budgets. The project
mutation lock has a two-second acquisition deadline; existing ordinary queue/saving limits
still apply when adding jobs. Stop and Cancel retain their existing independent paths.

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

Scripts may instead send `multipart/form-data` with a `file` part whose filename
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
| `slot_map` | string | No | Explicit Bambu job mapping, for example `1=3,2=0`; 1-based filaments 1–64 to absolute AMS slots 0–15. At most 256 bytes. Replaces the configured map for this job; never chosen from a suggestion. Also accepted by the simulator for review |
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

## Camera picture

`GET /api/v1/printers/{id}/camera` returns raw picture bytes with `Content-Type: image/jpeg`
or `image/png`, selected from the bytes, plus `Cache-Control: no-store`. No backend header,
URL, login, or error body is forwarded. All redirects are refused. Authentication matches
other API reads. HEAD is supported without a response body.

| Response header | Meaning |
|---|---|
| `X-Camera-Age-Ms` | Nonnegative integer milliseconds since this complete picture was received; cached pictures retain their original time |
| `X-Camera-Rotate` | Configured clockwise rotation in degrees: 0, 90, 180, or 270; the bytes are not rotated |

The service permits one in-flight request per printer and at most one attempt per second.
Other reads immediately return the last complete picture with its age; they return 503
until one succeeds. A failed refresh returns the last picture, if any, with its original
age. A picture older than 30 seconds is never returned; the route answers 503 instead.
Viewers must still show the age and judge freshness.
Cache state is in memory only. Reads for other printers and all machine actions remain
independent. Camera reads bypass saved job files, and shutdown cancels outstanding reads.

Each fetch has a five-second total deadline, an 8 MiB body cap including multipart framing,
a 16 KiB HTTP response buffer, a 16 KiB multipart part-header cap, and at most 4,096 PNG
chunks. An MJPEG stream is closed after its first complete JPEG or PNG. Image framing and PNG chunk checksums are
checked without decoding pixels. Unsupported, oversized, cut-off, authentication-failed,
redirected, and timed-out replies yield 503 if no cached picture exists. A missing printer
or camera yields 404. No request can supply or override the configured camera URL.

A picture never supplies bed clearance or confirms an action. It never changes readiness,
confirmation, reconciliation, or bed-check state. See [Camera](print.md#camera) for setup.

## Printer JSON

```json
[{"id":"workbench","name":"Workbench","model":"Example printer","state":"idle","slots":[],"controls":["start","pause","resume","cancel","stop","clear"]}]
```

| Field | Type | Presence |
|---|---|---|
| `id` | string | Required |
| `name` | string | Required |
| `model` | string | Required |
| `camera` | boolean | Optional; `true` when camera_url is configured, whether or not the camera answers. Omitted otherwise. |
| `slots` | array of objects | Required in new reports; at most 64 entries. Empty means not reported; see Filament slot fields below |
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

Unavailable optional fields are omitted. An empty fleet is `[]`. Printer lists also have
`care_due`, an array with the names of due [care tasks](print.md#printer-care), when there are any. It is
advice only.

### Filament slot fields

| Field | Type | Meaning |
|---|---|---|
| `unit` | integer or null | Zero-based AMS unit; null for tools and external spool |
| `slot` | integer | Absolute zero-based AMS tray (`unit * 4 + tray`), tool number, or 254 for the external spool |
| `material` | string or null | Reported material, at most 128 bytes; unknown stays null |
| `color` | string or null | Reported hex RGB or RGBA, normalized to uppercase with a leading `#` |
| `name` | string or null | Reported tool name where available; at most 128 bytes |
| `remaining_percent` | integer or null | Reported remaining percent, 0–100 |
| `active` | boolean or null | Reported selected tray/tool; null when unknown |
| `empty` | boolean or null | Explicitly empty Bambu tray shape; unknown is null, not empty |
| `source` | string | Provenance and limits of the observation; Bambu fields say "not confirmed on a real printer" |

Bambu reads bounded deltas from its existing reports (four units, four trays each,
plus external). Unknown or malformed values do not become loaded materials.
Missing entries in a partial delta retain prior values; empty arrays clear their
scope. Offline Bambu reports contain no cached slots. Moonraker (including U1),
OctoPrint and Duet only report tools already present in status, with null filament
attributes. PrusaLink tool-changer filament status is not reported by the shapes
currently supported here. Tool reporting does not enable multi-tool Start.

### Filament slot fields

| Field | Type | Meaning |
|---|---|---|
| `unit` | integer or null | Zero-based AMS unit; null for tools and external spool |
| `slot` | integer | Absolute zero-based AMS tray (`unit * 4 + tray`), tool number, or 254 for the external spool |
| `material` | string or null | Reported material, at most 128 bytes; unknown stays null |
| `color` | string or null | Reported hex RGB or RGBA, normalized to uppercase with a leading `#` |
| `name` | string or null | Reported tool name where available; at most 128 bytes |
| `remaining_percent` | integer or null | Reported remaining percent, 0–100 |
| `active` | boolean or null | Reported selected tray/tool; null when unknown |
| `empty` | boolean or null | Explicitly empty Bambu tray shape; unknown is null, not empty |
| `source` | string | Provenance and limits of the observation; Bambu fields say "not confirmed on a real printer" |

Bambu reads bounded deltas from its existing reports (four units, four trays each,
plus external). Unknown or malformed values do not become loaded materials.
Missing entries in a partial delta retain prior values; empty arrays clear their
scope. Offline Bambu reports contain no cached slots. Moonraker (including U1),
OctoPrint and Duet only report tools already present in status, with null filament
attributes. PrusaLink tool-changer filament status is not reported by the shapes
currently supported here. Tool reporting does not enable multi-tool Start.

Preparation records requirements and advisory matches in `estimate.note`, which
is also included verbatim in the Start summary. It reads at most 64 filament types
and colors from bounded sliced settings or G-code comments. Empty slots, missing
materials, and equally fitting slots are notes. Existing material and tooling
refusals are preserved. Suggestions give the exact `--slot-map` or `ams_mapping`
entries to use on a new preparation; they never alter a job. An explicit job map
replaces configuration for that job; explicit maps always win over suggestions.
Matching treats RGB and opaque RGBA as the same color.
Malformed API maps return 400. Mapping another real backend is not supported yet
(409); no machine action is sent by preparation. See [the guide](print.md#filament-slots).

Saved slot fields use the existing private job storage and its 16 MiB state cap.
Unknown saved slot object fields are ignored. Damaged optional slot fields do not
prevent restoration or Stop/Cancel; Start refuses the affected job. Start compares
slot identities, material, color and occupancy against preparation and confirmation;
changes require review again. Remaining percent and active selection are excluded
from that comparison. The Start digest also binds the saved review text containing
the chosen map. Copies keep the map and observations; preparation for another
printer rechecks them there. There are no new routes or automatic machine actions.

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
| `cost` | absent | Set only by the command line's `--prepare` when `[cost]` is configured; see [Local check cost object](#local-check-cost-object) |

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
| `usually_seconds` | nonnegative integer | Optional advisory median-adjusted seconds on job reads and upload replies; never replaces seconds |
| `filament_mm` | nonnegative number | Optional filament length in millimetres |
| `filament_g` | nonnegative number | Optional filament mass in grams |
| `filaments` | array | Optional, at most 16 per-slot comment estimates: `slot` (0–15), `filament_g` (number or null), `material` (string or null) |
| `spools` | array | Optional, at most 16 preparation-time bindings: `spool` (ID), `slot` (0–15), `required_tenths` (integer or null), `note` (string or null). Notes also appear in `estimate.note` |
| `cost_filaments` | array | Optional separate filament measurements; see [Filament measurement fields](#filament-measurement-fields) |
| `cost` | object | Optional configured preparation cost; see [Local check cost object](#local-check-cost-object) |
| `layers` | nonnegative integer | Optional layer count |
| `parts` | integer | Optional; 1–200 source-model instances on a generated plate; estimates are for the whole plate |
| `brim_width` | number | Optional; resolved reservation in millimeters around each model on a generated multi-part plate, shared by packing and preview |
| `brim_width_source` | string | Optional; `typed` for an explicit reservation, or `preset` for a known resolved preset brim; omitted when unknown |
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

### Prepare from history

`POST /api/v1/history/{id}/again` takes the history record's `job_id` and an optional
JSON object, for example `{"printer":"workbench","copies":3,"queue":true}`.
Send `{}` for one ready job on the original printer. Unknown fields are refused.
The route uses ordinary authentication, origin checks and preparation limits.
`copies` defaults to one complete plate (one copy for ordinary jobs); explicit counts
for a generated plate count parts and must be a whole multiple of its part count.
Several copies require `queue: true`. A successful queue request
returns the ordinary queue-copy entry array, including for one copy. A non-queue request
returns the ordinary ready job. Configuration changes are described in `estimate.note`
and therefore the new Start summary; the service retains original preparation options.
The returned ids, reviews and confirmations are new. The route neither starts printing
nor copies previous confirmation or bed-clearance state. An old confirmation cannot
start these jobs. Normal preparation and queue dispatch checks still apply.

The retained input hash is checked while making an independent private input for the
new job, before all ordinary upload validation, preparation, profile and printer checks.
A missing, evicted, damaged or unavailable cache returns 409 with a safe message.
An unknown history id returns 404; malformed ids and invalid copy options return 400.
A removed original printer returns 409 unless `printer` selects a configured replacement.
Retention failures do not affect printer controls or service startup. See
[Print something again](print.md#print-something-again) for retention, privacy, bounds,
configuration comparison limits and removal. Retention adds no CSV columns;
configured cost reports may add the optional columns documented below.

### History record fields

| Record field | Type | Meaning |
|---|---|---|
| `who` | array | Optional, at most four `{name, action}` objects recording the named login that started, stopped, cancelled or cleared; actions are `start`, `stop`, `cancel`, `clear`. Older records omit it. |
| `printer` | string | Configured printer id |
| `printer_kind` | string | Configured backend kind, or `simulated` |
| `job_id` | string or null | Tracked job id and repeat history id; null for bed clearance |
| `can_repeat` | boolean | Only while files are kept. Retained input is there with the right size (its hash is checked when it is used), and the original printer remains configured |
| `repeat_reason` | string | Why it can't be repeated; left out when it can, or while no files are kept |
| `job_name` | string or null | Safe job label; null for bed clearance |
| `file_name` | string or null | Prepared basename (input for simulation); null for bed clearance |
| `file_size` | nonnegative integer or null | Prepared bytes (input for simulation); null for bed clearance |
| `source` | string or null | Prepared-from input basename when known; no local path |
| `outcome` | string | `done`, `cancelled`, `failed`, `stopped`, `ended`, `unresolved_after_restart`, or `bed_clear` |
| `started_at` | string or null | UTC RFC 3339 Start-attempt time; null if never attempted |
| `ended_at` | string | UTC RFC 3339 terminal observation or bed acknowledgement time |
| `duration_seconds` | nonnegative integer or null | Wall-clock duration, including pauses; null without a start |
| `progress` | number | Optional last observed progress fraction, 0–1, for partial filament accounting; omitted if unknown |
| `estimate` | object or null | Preparation estimate fields from Job JSON; null for bed clearance |
| `statistics` | object | Optional material, slicer and reason labels for statistics; absent on old records |

| `cost` | object | Optional saved cost at terminal observation, loaded from separate private storage; absent when missing or damaged |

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

The private `history.jsonl` retains up to the newest 10,000 records including acknowledgements,
rotating sooner at 15 MiB. Complete lines are capped at 32 KiB for multi-slot estimates,
independently of the one-hour job-file retention. It appends complete lines and syncs them;
rotation syncs an atomic replacement. A torn final line is skipped on read and repaired
before append. Complete corrupt lines produce a storage error. Labels contain at most
256 bytes, omit local directories, and redact URLs; credentials, backend addresses,
confirmation values, previews, and file contents are never serialized. See
[Print history](print.md#print-history) for storage and automatic lock release after a crash.

## Filament spool records

These routes have the ordinary authentication, origin, HEAD, and no-store rules. JSON
mutation bodies are capped at 4 KiB; unknown or duplicate JSON fields and any query fields
are refused. `color` is optional; `slot` defaults to 0. All other listed body fields are
required. `left` is grams, 0–1,000,000, with at most one decimal place; internal and report
weights are integer tenths. Slots are zero-based, 0–15. Names, materials, colors, and printer
IDs are nonempty plain text of at most 256 bytes. Printer IDs here identify local records;
these routes never read or command a printer and need no machine confirmation.

Every success returns the complete spool report. Two spools may share a name; IDs decide.
Loading moves a spool from its former slot and replaces the record for the target slot.
Unloading an empty slot succeeds. Removing a loaded spool also unloads it.

| Spool report field | Type | Meaning |
|---|---|---|
| `spools` | array | At most 1,000 spool objects |
| `warnings` | array of strings | Damaged storage, unavailable history, or accounting-cap guidance |
| Spool field | Type | Meaning |
|---|---|---|
| `id` | string | Generated 32-character lowercase hexadecimal ID |
| `name` | string | Person's display label, not unique |
| `material` | string | Person's material label, compared without ASCII case distinctions |
| `color` | string or null | Person's optional color label |
| `left_tenths` | nonnegative integer | Remaining tenths of a gram |
| `loaded` | object or null | `printer` (string) and `slot` (integer 0–15) |
| `estimated` | boolean | A partial print has been deducted since the last manual set |
| `unaccounted_jobs` | array of strings | Bound finished-job IDs with unknown outcome, weight, or progress; nothing deducted |

Preparation adds advisory shortage and material notes to the existing `estimate.note`, and
captures the bindings in `estimate.spools`. Unknown weight or no loaded spool adds no shortage
note. Notes never refuse or alter a job. Prepare again after changing loaded spools. The
history estimate retains the binding; its duplicated advisory text is omitted. `done` uses
full weight; `stopped`, `cancelled`, and `failed` use last progress and mark `estimated`.
Unknown outcomes subtract nothing and populate `unaccounted_jobs`. Jobs never attempted
subtract nothing. Fractions round to a tenth of a gram; subtraction stops at zero.

Accounting replays retained history during service polling and spool requests. Weights and
counted IDs are synced atomically under a separate process lock. Restarts and repeated reads
never deduct a bound job twice. At 20,000 remembered job IDs, the IDs of jobs that history
no longer holds are dropped, so counting goes on. Restore unavailable storage before history rotates; after a long
gap check balances by hand. `set` replaces a balance and clears its estimate flag and
unaccounted-job list; it retains counted IDs. Unknown fields in saved spool files are ignored. Spool storage errors never block printer actions,
service initialization, or history. Damaged or oversized (over 4 MiB) files are kept aside as
`spools.damaged-ID.json`, reported, and tracking continues empty.

Local record refusal messages are listed in the [Not-sent message inventory](#not-sent-message-inventory).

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
| `slots` | array of objects | Reported slot identities, material, color and occupancy bound to Start and Clear; remaining_percent and active are null. Stop, Cancel, Pause and Resume ignore slot changes |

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

Plate preparation refusals happen before backend preparation; none sends a printer command.

| Plate refusal | Sending |
|---|---|
| Already sliced files cannot be multiplied or combined on a plate. Export the original models first. | Nothing was sent |
| Automatic plate placement is not supported yet by this backend. Choose another backend. | Nothing was sent |
| Cannot draw the plate. Use simpler models. | Nothing was sent |
| Cannot prepare the plate. Use fewer or simpler models. | Nothing was sent |
| Cannot prepare the plate. Use simpler models. | Nothing was sent |
| Cannot read this model for plate placement. Repair it and export a plain STL or core 3MF. | Nothing was sent |
| Cannot write the plate. Choose a new output path in a writable private folder. | Nothing was sent |
| Choose --per-plate from 1 to 200, or --fill-plate alone. | Nothing was sent |
| Choose 1 to 32 model files for one plate. | Nothing was sent |
| Choose a configured printer id. | Nothing was sent |
| Choose a copies count that is a whole multiple of the parts on this plate. Prepare a smaller plate for a remainder. | Nothing was sent |
| Choose at most 32 model files, or exactly one sliced file for slicer upload. | Nothing was sent |
| Models over 64 MiB are not supported yet for plate placement. Export a smaller model. | Nothing was sent |
| No parts fit on this plate. Use a larger bed or smaller models. | Nothing was sent |
| One plate supports at most 200 parts. Ask for fewer repetitions. | Nothing was sent |
| Plate models with more than 600000 vertices, triangles, or expanded points are not supported yet. Export a simpler mesh. | Nothing was sent |
| Plate packing reached its search limit. Use fewer parts or simpler keep-out areas. | Nothing was sent |
| Plate placement of 3MF resources in other model files is not supported yet. Export a single core 3MF model. | Nothing was sent |
| Plate placement of a project 3MF with slicer settings is not supported yet. Export a plain model 3MF or STL first. | Nothing was sent |
| Plate placement of this 3MF extension or resource is not supported yet. Export a core 3MF with base materials or color groups, or an STL. | Nothing was sent |
| Plate processing reached its five-second limit. Use fewer or simpler models. | Nothing was sent |
| Plate source files over 64 MiB together are not supported yet. Use smaller models. | Nothing was sent |
| Queue a placed plate for its original printer. Prepare it again for another bed. | Nothing was sent |
| Set a finite rectangular build_volume before placing parts. | Nothing was sent |
| Set fill_plate to true or false. | Nothing was sent |
| Set keep_out to at most 64 rectangles [x0, y0, x1, y1] in mm, with increasing finite coordinates. | Nothing was sent |
| Set per_plate to an integer from 1 to 200. | Nothing was sent |
| Set spacing, brim width, and margin to finite millimeters from 0 to 1000. | Nothing was sent |
| Set spacing, brim_width, and margin to millimeters. | Nothing was sent |
| The bed size is unknown. Set build_volume = [width, depth, height] in mm for this printer before placing parts. | Nothing was sent |
| The combined plate exceeds 64 MiB. Use simpler models. | Nothing was sent |
| The combined plate has too many mesh elements. Use simpler models. | Nothing was sent |
| The combined plate needs too much mesh memory. Use simpler models. | Nothing was sent |
| The plate part count is damaged. Prepare the original models again. | Nothing was sent |
| The requested parts do not fit on this plate with its margin, spacing, brim, and keep-out areas. Use fewer parts or a larger bed. | Nothing was sent |
| The requested parts do not fit on this plate with the {source} brim reservation of {width} mm, margin, spacing, and keep-out areas. Use fewer parts, a larger bed, or a preset with a smaller brim. | Nothing was sent |
| The typed brim_width of {width} mm is smaller than the preset brim of {brim} mm. Set brim_width to at least {brim} mm, or choose a preset with a smaller brim. | Nothing was sent |
| The preset brim width is not known. Set brim_width (--brim-width) in millimeters after checking the slicer; use 0 only if you choose to reserve no brim space. | Nothing was sent |

For confirmations, printer Pause/Resume/Stop/Clear, job Start/Cancel and queue
confirmation/dispatch, `"sent": false` in the reply is the only proof that nothing was sent.
Never decide from the wording alone. Without it, never repeat Start.
Messages are unchanged. `{name}` placeholders below are runtime substitutions.

Care routes change metadata only and never send a printer command. Their refusal
messages are included here for inventory completeness; they do not authorize a
machine action or replace its confirmation. In this metadata-only table,
"Check `sent`" does not imply that any printer command was attempted:

| Message or template | Sending |
|---|---|
| Choose a configured printer ID. | Check `sent` |
| Cannot save printer care. Check permissions and free space in the private data folder; printer actions are unaffected. | Check `sent` |
| Printer care data was damaged or too large and was put aside. Review care.damaged files in the private data folder and recreate your tasks. Older care totals are unavailable; printer actions are unaffected. | Check `sent` |
| Use a printer ID, a care name of 1 to 256 bytes, and a note of at most 1024 bytes, without control characters. | Check `sent` |
| Choose at least one positive care interval: hours up to 1000000, days up to 365000, or grams up to 1000000000. | Check `sent` |
| Printer care is full. Remove an old task before adding one. | Check `sent` |
| Use a care note of at most 1024 bytes without control characters. | Check `sent` |
| Use a printer care request of at most 4096 bytes. | Check `sent` |
| Use valid printer care JSON with the documented fields. | Check `sent` |

#### Read-only file inspection refusals

Inspection never sends a printer command. These messages describe file reads and
parsing; they do not establish printer readiness or permission to print.

| Message or template | Sending |
|---|---|
| The inspection limit was reached. Export a smaller file and try again. | Nothing was sent |
| Inspection took too long. Export a smaller file and try again. | Nothing was sent |
| Inspection is busy. Try again later. | Nothing was sent |
| Inspection failed. Try a smaller file. | Nothing was sent |
| The print file is empty. Export it again. | Nothing was sent |
| Inch units are not supported yet. Export in millimeters. | Nothing was sent |
| The G-code is not UTF-8 text. Export the file again. | Nothing was sent |
| Cannot read a command. Export the file again. | Nothing was sent |
| Cannot read the print file. Check the file and try again. | Nothing was sent |
| Cannot open the print file. Check its path and permissions. | Nothing was sent |
| Cannot read the file size. | Nothing was sent |
| Cannot read binary G-code. | Nothing was sent |
| Cannot read the 3MF archive. Export it again. | Nothing was sent |
| Cannot read a 3MF entry. | Nothing was sent |
| No sliced plate found. | Nothing was sent |
| Cannot read the sliced plate. | Nothing was sent |
| Use a .gcode, .bgcode or sliced .3mf file. | Nothing was sent |
#### Camera read refusals

These read-only messages never report a machine action and do not add `sent`. A camera GET
may have been attempted. They cannot authorize a Start, Stop, or bed-clear acknowledgement.

| Message or template | What to do next |
|---|---|
| Camera is not configured. Set camera_url for this printer. | Nothing was sent |
| Camera picture is not ready. Try again in one second. | Nothing was sent |
| Camera picture is unavailable. Check the camera address, credentials, and connection, then try again. | Nothing was sent |
| Camera read stopped because the service is shutting down. | Nothing was sent |
| Set camera_url to an http or https picture URL without credentials or a fragment, camera_rotate to 0, 90, 180, or 270, and both camera_user and camera_password for Basic authentication. | Nothing was sent |
| Cannot create a private camera picture. Choose a writable output folder. | Nothing was sent |
| Cannot save the camera picture. Choose a new output file or use --force to replace it. | Nothing was sent |
| Cannot save the camera picture. Check the output folder. | Nothing was sent |

#### Read-only statistics errors

| Message or template | What it tells you |
|---|---|
| Statistics input is too large or has invalid dates. Use a narrower period or repair the saved history. | Nothing was sent |
| Statistics since must be before until. Choose an increasing period. | Nothing was sent |
| Cannot save statistics.json. Check the private data folder and available space; printer actions are unaffected. | Nothing was sent |
| Cannot write statistics output. Check the output destination. | Nothing was sent |

Forecast refusals always leave the machines alone:

| Message or template | What was sent |
|---|---|
| Plan timed out while reading the printers and the queue. Check slow or unreachable printers, then try again. | Nothing was sent |
| Plan capacity exceeded. Use at most 1,000 entries. | Nothing was sent |
| Plan capacity exceeded. Use at most 1,000 printers. | Nothing was sent |
| Plan capacity exceeded. Use at most 1,000 entries and printers and 1,440 clear minutes. | Nothing was sent |
| Plan capacity exceeded. Use at most 10,000 entry-printer combinations. | Nothing was sent |
| Use clear minutes from 0 to 1,440. | Nothing was sent |
| Plan time is out of range. Check the server clock. | Nothing was sent |
| Use an away window HH:MM-HH:MM with different times. | Nothing was sent |
| Cannot read the server time zone. Configure its local time zone and try again. | Nothing was sent |

#### Project operations: no machine command

These refusals leave machine controls available. Earlier copies may already be queued; read
project show and the ordinary queue after an interrupted request. Preparation never Starts.

| Message or template | Sending | What to do next |
|---|---|---|
| Cannot write the project report. Check the output destination and read project show before queueing again. | Nothing was sent | Check the output destination. |
| printer: choose any or a printer ID of 1 to 64 ASCII letters, digits, hyphens or underscores. | Nothing was sent | Use a configured printer ID or any. |
| {name}: use 1 to 256 bytes of plain text. | Nothing was sent | Correct the named manifest field. |
| Part {part}: {e} | Nothing was sent | Restore the file or fix the reported file problem. |
| A 3MF has too many entries. Export a smaller file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Another project operation is in progress. Try again after it finishes. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot create project.toml. Check access and choose a folder without that file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot encode the project file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot encode the project report. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot inspect the file. Check access. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read a 3MF archive. Check the model files. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read a 3MF entry. Export the file again. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read a folder entry. Check access. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read or save this project. Check the projects folder and restore a valid backup; printer controls are unaffected. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read the file. Restore it and check access. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read the model folder. Check access. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot read this TOML entry. Check its spelling and value type. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Cannot resolve the project folder. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Check the project file and try again. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a .3mf, .stl, .gcode, or .bgcode file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a named model file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a part number from project show. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a project command from project --help. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a project file in a folder. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a regular file, not a link or device. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Choose a valid part number; count needs one part and must be from 1 to 100. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| No configured printer can prepare this part. Configure a printer and try again. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| No supported models were found. Add model files to the folder. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Part {part} changed. Read project show, review its old-version prints, then approve the current hash before queueing. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Project check found problems. Fix the listed lines and check again. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Project files exceed 2 GiB. Split this project into smaller projects. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Queue at most 100 copies per request and 5000 tracked jobs per project. Choose a part or a smaller count. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Reading project files took too long. Check the disk and try again. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Reading project progress took too long. Read job status and try again; never repeat an uncertain Start. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Save the project as UTF-8 TOML. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The file exceeds the project size limit. Choose a smaller file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The file is not regular or exceeds the project size limit. Choose a smaller regular file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The folder has too many entries. Use a folder with at most 1000 entries. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The folder has too many models. Use at most 500 parts. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The generated manifest is too large. Use fewer parts. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| The project file changed while queueing. Read project show and approve its current hash before continuing. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| This project was not added. | Nothing was sent | Correct the lines it names. |
| There are already 100 projects. Remove one that is finished, then add this one. | Nothing was sent | Remove a finished project. |
| Too many saved projects. Move old records out of the projects folder in the data folder. | Nothing was sent | Move old records elsewhere. |
| Choose a file inside the projects folder that is set in the config of the service. | Nothing was sent | Move the file into the projects folder. |
| Cannot read the projects folder. Check that it exists and that the service can read it. | Nothing was sent | Create the folder or fix its access. |
| Projects have no folder yet. Set folder under [projects] in the config, put the project's files there, and restart the service. | Nothing was sent | Set the folder and restart the service. |
| The [projects] table takes only folder, the full path of the folder that holds the project files. See docs/print.md. | Nothing was sent | Correct the `[projects]` table. |
| This project was removed. Add its manifest as a new project to queue more parts. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Use 1 to 500 parts. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Use a printed count from 0 to 10000000. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| Use at most 500 parts, including plates. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| count: use a whole number from 1 to 10000. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| file: choose a .3mf, .stl, .gcode, or .bgcode file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| file: missing, not a regular file, or larger than 200 MiB. Restore it or choose a smaller regular file. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| options: use plain names of 1 to 256 bytes and a plate number from 1. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |
| options: use the documented job options table. | Nothing was sent | Correct the project or read its tracked jobs as the message directs. |

Filament-slot preparation refusals (no machine action is sent):

| Message or template | Sending | What to do next |
|---|---|---|
| Use slot_map as filament=slot pairs, such as 1=3,2=0; use distinct filament numbers 1–64 and slots 0–15, within 256 bytes. | Nothing was sent | Correct the job option; malformed API maps return 400 |
| The slot map names a filament outside the file's reported list. Map only filaments listed in the file, then prepare again. | Nothing was sent | Correct the job map; preparation returns 409 |
| Slot mapping is not supported yet for this printer. Leave out slot_map and review the printer's own tool assignments. | Nothing was sent | Use the existing tool workflow; preparation returns 409 |



For a job prepared with `slot_map`, Start refuses when the reported slots changed since then:
"The filament slots changed since this job was prepared. Check them, then prepare and review again."
Configured mappings also require known occupancy and matching file material and color before upload and again before Start. A
slot that changes between the confirmation and Start is refused for every job. Damaged saved
slot data uses the existing refusal "Prepared file or printer changed. Prepare and review
again." Start refuses before sending. A mapping-related preparation error may append the advisory filament review.
The saved attempt marker is checked before these refusals: a job with a prior uncertain Start
never gains `sent: false` because its file, slots or project changed later.


#### Chosen slots and project revisions

These checks run before the job's first Start attempt. A prior uncertain attempt is
reported separately and cannot be retried by changing the file or requesting a new review.

| Message or template | Sending |
|---|---|
| The chosen filament slot is empty, unknown, or does not match the file. Load the required filament, then prepare and review again. | Nothing was sent |
| The filament slots changed since this job was prepared. Check them, then prepare and review again. | Nothing was sent |
| This slot choice belongs to another printer. Prepare the original file for that printer and choose its slots again. | Nothing was sent |
| The project part changed since review. Read project show, approve its current hash, and prepare a new job. | Nothing was sent |
#### Access refusals

| Message or template | Delivery |
|---|---|
| This login may not do that; ask the person who runs Print for access. | Check `sent` |
| Cannot read the access password. Use a private regular UTF-8 file containing 1 to 1024 bytes, or a supported password hash. | Nothing was sent |
| Not found. List the resources available to this login. | Check `sent` |

#### Something may have been sent: check the printer

These messages can come after a command or a file has already reached the printer. **Look at
the printer and read fresh status before doing anything else. Do not start the print again.**

| Message or template | What may have reached the printer |
|---|---|
| A pause was sent to the printer, but the command that ends the print was not. The printer may still be running, may already be paused, or may pause later, for example when heating ends. Read fresh status and confirm again, or use the printer's own controls. | The command |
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
| Cannot save message results. Check the private data folder and retry messages test. | Nothing was sent |
| Test messages were attempted, but results could not be saved. Check the private data folder before testing again. | Nothing was sent |
| Use at most 16 message destinations. | Nothing was sent |
| A message destination is listed twice. Keep one table per destination and printer filter. | Nothing was sent |
| Preview pictures for this message kind are not supported yet. Set messages.preview to false. | Nothing was sent |
| Set one of messages.address or messages.address_file. | Nothing was sent |
| Choose a configured printer ID for messages.printer. | Nothing was sent |
| Set messages.per_hour between 1 and 100. | Nothing was sent |
| Set messages.quiet as HH:MM-HH:MM. | Nothing was sent |
| This message kind is not supported yet. Use ntfy, discord, slack, telegram or webhook. | Nothing was sent |
| Check the message destination and use either token or token_file, at most 4096 bytes. | Nothing was sent |
| Choose message events from done, failed, stopped, attention and queue_empty. | Nothing was sent |
| Check the message address URL. | Nothing was sent |
| Use an HTTP or HTTPS message URL without embedded credentials. | Nothing was sent |
| Cannot read a private message secret file. Use a regular private UTF-8 file of at most 4096 bytes; printing is not affected. | Nothing was sent |
| Message settings are invalid. Check the destination and credentials; printing is not affected. | Nothing was sent |
| Cannot show confirmation. Use a working terminal and retry messages test. | Nothing was sent |
| Cannot read confirmation. Use a working terminal and retry messages test. | Nothing was sent |
| Test message not sent. Run messages test and type yes to send. | Nothing was sent |
| No matching message destination. Add [[messages]] to the config. | Nothing was sent |
| Message delivery failed. Check the destination and credentials; printing is not affected. | Nothing was sent |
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
| The filament slots changed since this job was prepared. Check them, then prepare and review again. | Check `sent` |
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

| Cost exceeds the supported range. Reduce the quantity or configured prices. | Nothing was sent |
| Local quote only. Nothing was sent to a printer. | Nothing was sent |
| Cannot read or write the backup. Check permissions and available space, then try again. | Nothing was sent |
| The backup is damaged, unsupported, or exceeds its limits. Use another backup. | Nothing was sent |
| Cannot back up {name}: {per-file or total payload} limit is {bytes} bytes. Move files you no longer need out of the data folder, then try again. | Nothing was sent |
| Cannot back up {name}: the interpreted state limit is {bytes} bytes. Stop Print and check this state file, then try again. | Nothing was sent |
| Cannot back up {name}: the saved state is invalid or exceeds its interpretation limits. Stop Print and check this state file, then try again. | Nothing was sent |
| Cannot back up {name}: the config size limit is {bytes} bytes. Check the config file, then try again. | Nothing was sent |
| Cannot back up {name}: the file and folder count exceeds 32768. Move files out of the data folder, then try again. | Nothing was sent |
| Cannot back up {name}: the name or path exceeds the portable path limits. Rename it or move it out of the data folder, then try again. | Nothing was sent |
| Cannot back up a folder deeper than 16 levels. Move it out of the data folder, then try again. | Nothing was sent |
| Cannot back up a file whose name is not UTF-8. Rename it, then try again. | Nothing was sent |
| Cannot back up the file index: its names, file count, or metadata exceed the portable backup limits. Move files out of the data folder, then try again. | Nothing was sent |
| Cannot back up the file index: the index limit is 16777216 bytes. Move files out of the data folder, then try again. | Nothing was sent |
| Restore needs a new or empty folder whose final name is not a link. Choose another --data-dir. | Nothing was sent |
| The data folder changed during backup. Stop the service and other Print commands, then try again. | Nothing was sent |
| The saved records refer to missing jobs or print files. Stop the service, check the data folder, then make a new backup. | Nothing was sent |
| The results file is damaged. Earlier readable answers are shown. Back up results.jsonl and restore a valid file before saving another result. | Nothing was sent |
| The last results line is incomplete. Earlier readable answers are shown. Saving another result will preserve the incomplete line in results.jsonl.damaged and continue. | Nothing was sent |
| The results file is at its retention limit. Earlier readable answers are shown. Saving another result will first remove older corrections, then answers for prints no longer in history, if needed. | Nothing was sent |
| The results file has no room for another answer without losing a print still in history. Back up results.jsonl and reduce retained history before trying again. Printer actions are unaffected. | Nothing was sent |
| Print preparation details could not be read. Piece counts and filament presets may be unknown. Check result-context.jsonl, permissions and available space in the private data folder. | Nothing was sent |
| Send this request with Content-Type: application/json, or without a body. | Nothing was sent |
| Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address. | Nothing was sent |
| Waiting for fresh Elegoo status. | Check `sent` |
| An earlier import ended before its queue result was recorded. Check the queue. To request this part again, remove the export, let the folder notice, then save a new copy. | Check `sent` |
| Cannot read or write the watched folder. Restore it and check its permissions. | Check `sent` |
| The file changed while being read. Waiting for it to settle. | Check `sent` |
| The watched folder is taking too long. Check its disk or network connection. | Check `sent` |




#### Local spool record refusals

These messages concern local records and do not carry `sent: false` (no machine
action was requested):

| Message | What to do |
|---|---|
| `Use a weight from 0 to 1000000 grams, with at most one decimal place.` | Nothing was sent |
| `Use nonempty spool names, materials, colors and printer IDs of at most 256 bytes, without control characters.` | Nothing was sent |
| `Use a filament slot from 0 to 15.` | Nothing was sent |
| `Spool not found. Run spool list and use its ID.` | Nothing was sent |
| `Spool records are busy. Try the spool command again.` | Nothing was sent |
| `Spool records are full. Remove an unused spool first.` | Nothing was sent |
| `Spool routes take no query fields. Use the JSON request fields.` | Nothing was sent |
| Cannot update spools.json. Check the private data folder's permissions, free space and file contents; printer controls are unaffected. | Nothing was sent |

#### Retained-file preparation refusals

These local preparation errors send no machine command. They do not authorize retrying
any previous Start. They use ordinary preparation errors, without a delivery marker.

| Message or template | What to do next |
|---|---|
| File not kept. Choose the original file and prepare it again. | Prepare the original file. |
| Kept file is missing. Choose the original file and prepare it again. | Prepare the original file. |
| Kept file is damaged or its hash changed. Choose the original file and prepare it again. | Prepare the original file. |
| File removed for space. Choose the original file and prepare it again. | Prepare the original file. |
| Kept file removed by request. Choose the original file and prepare it again. | Prepare the original file. |
| Printer no longer configured. Choose a configured printer with --printer. | Select a configured replacement. |
| Cannot use kept files. Check free space, permissions and kept-files/index.json in the private data folder. Printer controls are unaffected. | Correct private storage, then prepare again. |
| Use a kept file's 64-character lowercase hash, or --all. | List kept files and copy a hash. |
| Use --queue to prepare several copies. | Add `queue: true` or choose one copy. |

<!-- not-sent-boundaries
access/http.rs 1678af2521503e9a2579021133d1144670ccc5f92b64198580eb6b1316aee71a
backend.rs 200f84ed7cd594697b5a19fe67e86784c60129abe1dd82551508ab075bd32b52
backend.rs 4b1aaee4a5a15bbf08cf29510cd88d980715f1fc4e5d62c021ee2d04ce8e2505
backend.rs 5dd14acc96d896411b9c1957e90bc40b546f61fde86f28c175bce926d786d8e8
backend.rs 65f8e20484e326b225479673b188b4ebe494b11e8dd7acc505661d7dd9085716
backend.rs 6b6b346d257d068b784072bf6c6cb948794c37ccf0b59df01ae59b46a746a47a
backend.rs 96de41ddb35495fe35803e0911c7181e254dca16aa848a282bc94ddae52c808f
backend.rs 9f47d2a0c81981e4242441e52a6883a1ce303e90e4f37161e9d05b61ceb48da0
backend.rs ac666a0cf9a9b4d5fe221806302e1d744b71afc129e9aac2b3521210e1df8b16
backend.rs c493038b05118257194551abbbca1c8e1b83beb1cb7b8b7e020bc51a6ea0093e
backend.rs cde62a3e94275795c83759b18fdba9eeecec9fdbcb4774c86c620071aef958cd
backend.rs f2ca601e47783528def15f63e68eb9a1e441f419872f09e2038256389dda4920
bambu.rs 1628b72b25203162bf31429610b650f6e0a957ba2b3092e0d3e38f1f80c7a71e
bambu.rs 22148d3a3dfcd23afce996cb24c202248127d1de42d77ccbe78c4abc4bf0990e
bambu.rs 36135b4c892e4c13feb6be6cbca4cce6ab5a39e2abc4b030df8120d8f50c07dc
bambu.rs 6a55ef14a0690a3f070a0057d993aa57f58c15f01720ad0aa3bc455ef7128664
bambu_control.rs 16f49e433fdd32186e53fe57ad70d721613b7cefd41a9fd632e58b109ec15349
bambu_control.rs 21f22ca562a4c1cef60b39841ae509bef1a4ef6faae9ae89a5e8f2c6bd02564d
bambu_control.rs 2360aed4a90982a6dec86540ad16dc3ed97f50970efbf6e40c926984e976d8ef
bambu_control.rs 29b6ad1f683264a833fb9c5c3251a2e03992f8f0b0d83f986e79d530ace606b5
bambu_control.rs 2e74e151a2ef5ee2507a58683fe4bf9695e4ea7c3b87bbab341081cd1bcecdbc
bambu_control.rs 3f2488de6adc5421e6aa48dbc65fea185bc75a1bb25ef1862997ff27d259a54f
bambu_control.rs 53b5af13bdd86bc37bf61f0fb9f3760638d70bea40b157f17da4f7b8afdd2dad
bambu_control.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
bambu_control.rs 734768b21b2badd2f0c815dcc627c22a7501f7e0502da41d0d18c655b1e29e88
bambu_control.rs 73a27c3398706a695d0544256cfb8134644faaa626006443f41aa454ad824f85
bambu_control.rs 807221b6e2dba2ec29ede3c7552d41d60cde39797cb4932254e9f7a55149cb4b
bambu_control.rs 9fc1442c65e8c4f536178e5c566c6c148b51f85d8efaeaaf44479b090edfecc1
bambu_control.rs ac6c6de4683255bdeea0a61c83fc332c85fe18ed1863c54740ad7bffd47eee39
bambu_control.rs b549575313539eb7f572845b026b6ce7f934bc58cef67ae64e80cd9c85cddb7e
bambu_control.rs b87759d31a94fa6a357277f22c5efa126f27699857ed5210f468d3a360ced1ab
bambu_control.rs d661d4bf22bac2593068bf3638f9e9e217438d2443af07a1b1880ed908bdfc9d
bambu_control.rs decfdcd591859e3edf4fd69c749dc3c99f10213a6b71aab64e6a4c4f8ebeb222
bambu_control.rs e907d64c3853220494b92d615125d780aef4d5c5e4846cba2f71853de379bb58
bambu_control.rs eb1618200b1eef5e98106269aef3c581a171c7f48d61eed3df3da8d8154f63c6
bambu_control.rs fbaa0532afa1331c306fb6acaa59b8ec4687166c865ccaefe05bca6402cc4842
bambu_ftps.rs 0ce82cb53313230dc324800752512438ec2753baa3a95f8f0df8f4c76004969c
bambu_ftps.rs 5a8da17b39da7bc4b8e9730098e5a4d22efd484273ed39efe76516d14ba97bc2
bambu_ftps.rs 7668f4b7862251efec1bac5ffeb53ba2463a1e075842faf78dca3bb9d79ae789
bambu_ftps.rs 8791be4223834a92c1bfea5d17c35c685ca8a6ccbc2d5c70ed05f5f3e7fa99f3
bambu_ftps.rs a545e07260d001ed1be1a201cf312a33dfbc49f20c467d80e8f7b7e22662d3ba
bambu_ftps.rs a589cd2ed0ec90d3eeba18c23062c24deb644c67e1b2b978a406cb0de1c2e4c0
bambu_ftps.rs b33b52b4ec90bd11fa247142e06f6a4b6d98e3878495d91051b97fb2eab44e2f
bambu_ftps.rs db8f1f5fb210af3f48d46481469aa1712ead271e2e1f3c1dddc95e316758b342
bambu_ftps.rs e37523a1b0e3db8a47f44a360fa8ff071bd41e3dc38eff22e6183d04b931c723
bambu_ftps.rs e6507e0ad34758d7f11d72fe6685a05dd7afd14bc4992c29edbe593dc9904d65
bambu_ftps.rs eea3f1bdc3553d5770cae0cf382fc959c56319161ee5d79d4414035209c05ea8
bambu_ftps.rs fec6d95dc68fcfb3e5f4324efb255287a7a256ba1fbcbb10f5f5012492ad048c
care.rs 19bce528a69225195b10f306563c0788abcb49eb1202cbd253484e05a40ca20f
care.rs 38bcc6b5baacc3de7f2b375a13bb9fd3b779e175062ffd69dec7041f14bc02f2
care.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
care.rs 82ee222c0ece9d1fc0c144972df8bb1d445d4a53cd0b5a16527f598555a6d685
care.rs b358a2d5868a6c2fd233fc3837479d08125e895111967560a139824708dbe2f2
care.rs f861e0937fd68d65fa7ff3124f0c85f7a3c989a2a352fe96278fcf7ad3536ff2
confirmation.rs 1678af2521503e9a2579021133d1144670ccc5f92b64198580eb6b1316aee71a
confirmation.rs 458f7ad60b0054a8038e21172dd4ed12d44f8d99850633db42e72fb381219e72
confirmation.rs a723aaf9a565c131bcaca64bcf9481a3ec70c5ddeb428c888508d274aaa6a77f
confirmation.rs f68fc5345a35bd6328c8b8c60c152d89c6f4332bfae1206e697bab9f22c448e4
duet.rs 113be0e7003398a62e3790bddf8f6f91319d7698a11c93089f3da636cadc676d
duet.rs 4b7d58ac66e2d2b023322609f9392c8b3d79e0f821283c2ed54c21d88a1ff877
duet.rs 4ecfb6c4e338204225f4211280beef2c3395f351d31f9e1dff0fd645d2dd786d
duet.rs 51cadf2bc15db0efef71a79ea9da3321a3533df1d8a7a128310ed2db0adec02c
duet.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
duet.rs 5ebf808fe2399ed30c9fb5526f59eafbd458b4470c3eb0a52cfe0ae95591843b
duet.rs 61427e3faf9e936a0e44da18e80bea3c88b53b7530b3776c1a53a6c41fb26c32
duet.rs 97186d30902c63c69a530445014e8013a70a5422030bb96ee9144c81ec02b7ac
duet.rs e039cf7a2d528ce7ee5cb474d55eccf7466c134661cb9e96c394a61547a06792
duet.rs e58093dbb0df00f6eabfb964f91b81df83f3b642c52ed833752f9f88217b0ece
elegoo_sdcp.rs 08613954d0b882f0dc4ade10491520ab4896161a84a7decc204dae15f5a30df1
elegoo_sdcp.rs 14fb073bd97201f1639c8157bd26cf9a70f6816d6a21398ce4ec63fefbef03b0
elegoo_sdcp.rs 239ee3bdedadcbf10fa9971731f241d0ab236b622a6790228db93e8e57d971da
elegoo_sdcp.rs 45a79940a408d8b215e591a6bb260fc265ea5f20b364f260451b9636d0f1fca5
elegoo_sdcp.rs 5791a013bb5ed94e9f1023c5a24d820ed0b1c19b564ba1a4b670e82790bb9ea1
elegoo_sdcp.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
elegoo_sdcp.rs 629d91e47d06215854dc34fd20d45337a985a63cbccb5db9fd26342db2490981
elegoo_sdcp.rs 7ec3f2331fec072e6ebdccaf8f07928ba146914a93845de9f9527c5dd9ba0db9
elegoo_sdcp.rs 819ed696419b929eb5178f1f228598f732086fec7f2abde7b0fcb13354fe24a8
elegoo_sdcp.rs 94b499615f4742024167af38cf9878525f94948d8dac0bb151ad78cf26a2ce55
elegoo_sdcp.rs a1e55f05fcd1a9f607fc8d7c51b036b6c039d28083f8fa55f56b38ba4d50739e
elegoo_sdcp.rs b02fd11948385f05e360c7be5fa17ed14cc8fa8052480ad43fcdea0bc82fae47
elegoo_sdcp.rs c556d32398e31ace35e27cab9ba2aab7bff2e9e853121a7b5dd5f612ad6bd7b7
elegoo_sdcp.rs c7a99c0b706f87f6a796ad6843723343dad633a678237dedad149844c8b8603d
elegoo_sdcp.rs e4858eb50641992c5d07a67aa23aaad3d9a084ada9bece6cb6927a738273dbb7
elegoo_sdcp.rs f2ef92394d465c33f041ce11a1ae0c6d89b8ee8918b86db0ec6049d5174c6dca
error_reply.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
kept_files.rs 2e4f229ea8928db1d8f62f257cc4f3dde94d11e3d74ac4bb21b48914090c8ee4
kept_files.rs 42539caebadbc5697692724a6f7cf7f6ae1956fd3f3df3090f38335ebdc2d738
kept_files.rs 4ad3bc664d7a90adef967d08859166bd1b6616f2021934e51430754e3dcf17f2
kept_files.rs 6ad0061a3c277e3cbf1c4a33c95b4c0c42907bae6be37ca3f2b4c784062a0440
kept_files.rs a0800c1fba602c342a6bb6ed3274f312e55c0844a9f0fafce01b72e213cf7217
kept_files.rs a6f6bc06e1fc63f7a30016ad82f0a6cfcc134ebfe04dc53d3230c19d1f27dac2
kept_files.rs a9bb6d1411d2dd86c8496d9199596993be1b722715362d001e59fd23e2b591fb
kept_files.rs b8b7fb3f1b2dde68a3c3a7dd9f7737146ab22b62f53d3e9ae3d69efe71edea37
inbox/io.rs b2211fdff54c20599cc47e77a30f404c2f124ebac0cfedfce0f69f7a3cce6977
inbox/worker.rs 0627b5cb32683f8b8d818bc53e922824cdf7ffd40153c596391ba3bce3cf5507
inbox/worker.rs 24ebfdda158fff581b081bfa59e3c1d64e3dedf3db90c7fd6d9da98069dbf80a
inbox/worker.rs 6ace4e0fc329b93c400e12eb401a984ece5dc5d638d3d9504cb70c8f6f306419
inbox/worker.rs 5dcdd32ba642e8063ac58465ee9eac6fb38ac08b9f35fd7980e466dadf2000f9
inbox/worker.rs c53fa98519e9dff80e0215f2011f14fd0b1f4b1075e2e18b82e6b360327695bf
inbox/worker.rs ed69a9eee590110918cb094b0afe5df423ddf894ba8ab5dc4540d981edd6304d
moonraker.rs 1027ad564d3a9b2d878fa5171af55067b4c1fbec1cd13e0a27b2f353257347e8
moonraker.rs 15906f0b3d763ed871bf422b59f04f6bf7d43cdc090443f37eb8085fd148c99d
moonraker.rs 23bf23fc423272e282698e17e8c66106fa69a1d8619e7904d368c8fc2d4939e0
moonraker.rs 3363157e8620dcc24ef938b8cad59c4d98d1a167f11c3044aa2b5e5d6500e19c
moonraker.rs 4559e7937619b28b59f90e653c342dea0cdb984dbaed2b54a251ae776e827c60
moonraker.rs 4fe54596a8c0fd9d7643891292a40a68348cd8f9d3c42a0d9b7d9ea8c912cabe
moonraker.rs 511ebfa916c65e6c06b659f24a629561efaef6f3434f78a252d0f60a8df48c00
moonraker.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
moonraker.rs 79bbf5b34ba6d9bb677c84b417c49e4822b64280cf5ea994e62f6962453133a8
moonraker.rs 7ed88659c3705222eb0d978027803332861a9f3cdcf07ce4e530dac7eddc4994
moonraker.rs 9e2f65177bf77d95d7ad615080cd9692ec94ebdecc4c4c96132918378e8b1dbb
moonraker.rs a6a224dde57db63f842d4e740e7c0c753f5b1f5f7bca4946b5891687e1046609
moonraker.rs a979e7ba4d7614960984f0bbe1c2de4a25f25c27cad3855bb612806b894ba35a
moonraker.rs b27a8ab054ef2aa48e9d76617b28946b16e5ad35b14f26d2c26c2bb5b57cfda0
moonraker.rs eadc258474725401a33ebc0bd83132e5c42e2c21a8fd5086073b6be9b0ccb251
moonraker.rs f674ed6009d8a8d664a320e98567412b26c09c2a7cbdde827b2d6efdee67d4d2
octoprint.rs 0cab0eb26700a75c47a7f536103fd2560270bbcd61893295d12f089fb9d17842
octoprint.rs 0cec382495114f0c073b7fee0d89b7d298af9e1157f392e777bc5fd10b7a3bc4
octoprint.rs 4e848c25ec1665f94d88eba7ecc8bc900d85b8655da31fa3f91a67179c155595
octoprint.rs 4f13c12f1968cf75b4024bae421eafe52a5316fda4ec0c35ddd5de975a3ed8e8
octoprint.rs 59ab367cde79cccc6f1a1b3cc884b41bd6b796d6065fc56a09f0b98ee652173d
octoprint.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
octoprint.rs 93f8267ff55352cd9c305829e44d7ff401d124d661bba43a3d2b67a6c7dae8ed
octoprint.rs ecbdf18fa808706c1ff5784516abffb49850ff563f288ed04da2555da475fbb9
octoprint.rs f785b1fbf723bac6cffa57a2b940240f9c1120b77c7e1aa833f1fe0a6be7d9a4
printers.rs 02f9d1e4fb5d49deaf8a6bd70823899f83a34c98f4b6592340bfc89037805bff
printers.rs 0ab24ce78ea780becab48745a26964a486f40761c2a28cafc2e4238b987fe3fb
printers.rs 19cf0988e5e67017dcb645581af1047ab617c99ce17ffd37e58baef7ea7807a2
printers.rs 1ae622c066f884acc4b1e2cef6a18b29aa9ea8c6222a2e3b04cd40a59c3b7a8d
printers.rs 21346aef3f7df1b1f2b0c0a1e52b02678d217eeaa6df3a37e88f77e9b7d6b203
printers.rs 213feb1d4e2bc592a5c0813fc6448d8bee8494e4688af2ba2bfa07c5fccc02aa
printers.rs 22c0eb3a5ced6d0074fdca0cfa323c54abb5f4fe8f859319810c900fd18761a1
printers.rs 24bcbe9ce64c3a5e8c6a3b7e885f6e82f953381488955a57b6a434092055dccf
printers.rs 25baed8d33ad15dd6a43c8f91f2b812302eb18eda7e349ca0c2acac97b9eb0fb
printers.rs 2668b31029c4e0d4dcf1be8c98cd7a153b7292aa48cc368b19e11418859775a0
printers.rs 2914aa3fd2ceb73eb0cdb0c082df02a38f0af2ebeea3a57f5a83bd313ae9b762
printers.rs 2b82cddaf5bcd706ca7bd03a533b8487ee157118a1d2b531f3b988bc93a08514
printers.rs 2dc8b7de170250d2635fdf24a4753458424eff32f4931044296bd50d92a1dc15
printers.rs 30680b68fd898aec2d4cffd9710b485c1600e032087644659b68f570f66b427f
printers.rs 369a4dc9e547a393c5cef42d8c0028eec8e6c85e7e6200ee5a7cdbac38576afd
printers.rs 3d0860aae1a688950cc611b7e8f94f006d77e0fac608674ad98f683773a87df9
printers.rs 40796d3d2f22e88e9e1f6c548bd0a52923810bdc921e17a6ed2240f83b363d39
printers.rs 426fcb4f710727560bfcdbd6836886ff3cd8284f1d3fafb0fb9648c104b0182d
printers.rs 4c644b6ef17e624505eb0a280e6af7466cedc4050a219f234ebabdb69a558946
printers.rs 4dce18dd8907c55c7ec5c8c8f34da874793f1146e35d4bb21285ce013ae310fb
printers.rs 4e1f429231938004d1baec35fe85db258a6ae588e08ee8787a32f50e2cf1c267
printers.rs 511f85c4cd9a8bbdfdd1590d754633e382cd648f07301164a44d80fbb9603880
printers.rs 5791a013bb5ed94e9f1023c5a24d820ed0b1c19b564ba1a4b670e82790bb9ea1
printers.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
printers.rs 5b1c72dc73e116037b9e9cec7e4feccdc9f12ce7abd7206b15be86a768ff4393
printers.rs 5c8ed23fcb9509dff7c3760f328550b2a6a76858ef77d18ea2a46d559c0433e5
printers.rs 5f37364deef4aa945a25a5f0b1ddfcbd9eeec343698e62f6c3624b5aadefb083
printers.rs 629d91e47d06215854dc34fd20d45337a985a63cbccb5db9fd26342db2490981
printers.rs 66e9864feff7db238fd078299971ac2d32bd0fe51ea1b88fc1bf5e8cc612e6b3
printers.rs 6add5b03dfe54add857c2cdff6d4372c93a32f27c668f8beea529ffc7890d9db
printers.rs 6bf3d45b3025bc9f8c61bcbf6988c58947328e23a4a0432caed7493ab8b69283
printers.rs 6c085ea0fbd621cfe91fd5861bad675f39689a7afe593a7800e4fa4009b8aae6
printers.rs 6c1c8921064f56c6b2efab2e804a9f28ca5d6e516fe7a289379818e0749d3db3
printers.rs 6cc8481895a5599e81d42cf461a4425344a46982c6c2527a9c2723a0316e1d55
printers.rs 6d24534560283f369d01b9cbbadb45175fbe50cbb5303886e8fedafd9d9c10a8
printers.rs 720896b964f0aaef24e0941c85a0134a12583cffafb137950d68fc0577190e57
printers.rs 728bf12f1b10c6234185dfd16bdd1e2fb2dfc6ce0182aad41ab2d22b0997ae1a
printers.rs 72a7c25ad8b3baaf29124d60e027499d2bf6d62c5f536960aae18296fa7067a6
printers.rs 75da4d23397e04688ee7b6cbd7ff57684c2e7cb17ae62a961765837baad84bea
printers.rs 786ac08ee45106e5ddb236af29307658713469ab8adb9c29a466ed6776ed0e82
printers.rs 79304cba03b966f23331e2432568a47ccf5245ad62d5568b9d11ba2858b52f8a
printers.rs 8520c721e710f364f854312098386c24e0439b9a99822a54d6895e73858ae367
printers.rs 86cdfb1f9cc91710bced6f99d1c3f22efabd16a4d20fcb81e2adb6613a0349fd
printers.rs 8a5beb59a41902f9696fadc03188b5565eb58077f6e6cd20304ed60448396498
printers.rs 8f0ef858aa1a0b70d2ae9f701c7879be7f5051d5111b81b5f0940f86716ca0b5
printers.rs 9f1878478be909c756e86051bc419b7c959781ae62ad980bc47826b22ff7e230
printers.rs aa7c539860e5f00b3fd8ca872f21f5955e1248330df553e1c5010ef8d34e0cb1
printers.rs aba6927181f633f1e71bd06a5bcf4682fbc2fdbc92daa4fdb75dca52a991a5e0
printers.rs adcf83157c06a456c2b633f90c33e3b6f3da992048f2a4952922dc5a586360bc
printers.rs b0f72f7dca32a3491388e0c6742b97d551e63f45e52bde331cab2e369be5ad9e
printers.rs b465b7afbd58dbe388e52858a09be06ba6c8f8ad97faf16ce2c2aa70064c6205
printers.rs b61d61887ddfdbb7fa3a6a492509cfac78e9b0703f0872fe2c5990badc4767a3
printers.rs b992ec3fbb0d93d1afe9a554b57006f42a0edf3a0f9232f1d80443b3b6d8f91f
printers.rs bcbbee1654ed8ee48d1c2c288e5bac842327d05ba29eb331fb0f1c43685ed419
printers.rs c3621e9ea1c089c3c12a3f8d71e1dbdeb014a137874ef7ccdd8162c2e9ac1e96
printers.rs c38905cd9f38e0bc281574b0512f31d2e1a1f5ff3d16118aa7cae0a5c04e142e
printers.rs c477d44e3d0164b658088bf606a8eae191050eb03dc9f89e8cae232220c6df47
printers.rs c4cb3c9e80cc46782ecb3f3fb377f89ab4e4b7a63e8c717a5c988aa1394c78b2
printers.rs d1a31ee622dfddedb9d4dd089f2da2c756f277593831ce1e9fd481fd3a4197de
printers.rs d31725c9efbe7ba3afeb6dacd6550a58b37afd88950808878807d663b0093b61
printers.rs da140960744c1f967746d32f575b9c78f27f204d68ec928fe0689b598a5af950
printers.rs dafce18c18650cf35010e91277b83308f4a35ed39510fefaf026557471f333f9
printers.rs de337211104385b11b4dd8bae17a921141fbd4a15040d1efe005ce64ed521405
printers.rs e020798a7a4427eeb3b903983085755de28c4ae1117ba504c8ac469faa58b21f
printers.rs e4b8d4b3403c88558a41c4c31e99e9c616b4851042d30c45d34966d8eaa2c61e
printers.rs e4f196a125859be21f75108d07bbd8be8126e7f9a2158849a8af4b3f847fd8b0
printers.rs e822f808ac9a8be55ab79b0b678aad1ea17a50a6ac7582ce50c7ad5f0f1aa35d
printers.rs ea4c78f5ba6fbbd388f19270c558e10bda8768f7381b587e40e094cf2639ae92
printers.rs ea7bf2b6d35e8c500aca04decf8362a1d4008db40b18530e38b088881252f43e
printers.rs eba356358a01718ca7913563b34e4579ed466cfa449cd6ce3bb0751cdd1661ae
printers.rs ebcdf45fc4da85d172d30a25af470d23911ffe33955bf613da6ae7958cc29de3
printers.rs ef8b40d1ae691ddaeafb502e43ab3c05995c25e9c60119bcb8192eef3c0c7bff
printers.rs f552c31098676013457d303b544f10472ee21dc98f6419eaec01668cd666456c
printers.rs f5c808aa04f298c03421f8ed0508eb206157ab5a2b6c639d43bf04ebb452ecf5
printers.rs f8c84e3bc678027d6ba5746b7e7a4b46a5f8efcf7007125047e9983e00d52ec3
printers.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
printers.rs ff77743ef70519324f9d320831ce2c4dd0eab0adc0ce9f4eab0175e53db55c6e
printers_duet.rs 14fb073bd97201f1639c8157bd26cf9a70f6816d6a21398ce4ec63fefbef03b0
printers_duet.rs 1f8a3ff9bd2564f0cc9c9125acc27e0da391eb78ee48d97ebe4ffb329564353e
printers_duet.rs 2668b31029c4e0d4dcf1be8c98cd7a153b7292aa48cc368b19e11418859775a0
printers_duet.rs 2c744ea352ab4f303cd6e7785da9ac506a22b4ad31eb8408720d79b4bd4de7fe
printers_duet.rs 30680b68fd898aec2d4cffd9710b485c1600e032087644659b68f570f66b427f
printers_duet.rs 4dce18dd8907c55c7ec5c8c8f34da874793f1146e35d4bb21285ce013ae310fb
printers_duet.rs 58c3e53f0bd5e39a0b99e6d98b36614a5b9c60930b3fb05f95162faf77ee29e9
printers_duet.rs 6c085ea0fbd621cfe91fd5861bad675f39689a7afe593a7800e4fa4009b8aae6
printers_duet.rs 6c1c8921064f56c6b2efab2e804a9f28ca5d6e516fe7a289379818e0749d3db3
printers_duet.rs 6d24534560283f369d01b9cbbadb45175fbe50cbb5303886e8fedafd9d9c10a8
printers_duet.rs 6f4dd5a13de8d0301d49b2e147254fe5191cf4c8adf291b2653977d515413f27
printers_duet.rs 72a7c25ad8b3baaf29124d60e027499d2bf6d62c5f536960aae18296fa7067a6
printers_duet.rs 786ac08ee45106e5ddb236af29307658713469ab8adb9c29a466ed6776ed0e82
printers_duet.rs 81f87023a15a4a8bdbf320c8d6cc99ee0714b24b28558d5ae91a62e570cb8827
printers_duet.rs a6d9cfb5554c8dbcc85f9da6669a6e635f270e6c58ff14fc8ddab3141b90c2ae
printers_duet.rs aa0286dba53d6166282f5551cb0ae3f7102aa4931f62631eb09129bb86ae2338
printers_duet.rs b465b7afbd58dbe388e52858a09be06ba6c8f8ad97faf16ce2c2aa70064c6205
printers_duet.rs ce0440634a78380e61fcee5efae08db8f10c70532cfb7d1582fefa5dc46f6d01
printers_duet.rs db2c11bde596e43b936308b14f5dbe6ef865f53371cc7612daeaab75ce003599
printers_duet.rs eb241deee9be76301093bbad0cf8ecd4004a7948ef9acd5f0b39a733f14d68e8
printers_duet.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
printers_repetier.rs 0861b726353b66236c60e7a2a6792156a9490e64a67b321c6fdf89c50936b4c0
printers_repetier.rs 1fcecbd229cf17838dd03689b72a658031920c860ff2322d2992816c232a9816
printers_repetier.rs 2668b31029c4e0d4dcf1be8c98cd7a153b7292aa48cc368b19e11418859775a0
printers_repetier.rs 2d5880b2c7bdc1b747e41832d7c1d256b9ea20a8c8ec513152c2f7be60cda2d6
printers_repetier.rs 30680b68fd898aec2d4cffd9710b485c1600e032087644659b68f570f66b427f
printers_repetier.rs 3bc82f84e358e78894d250251f5bb47ab2208c62f0055a298f991805b246c37b
printers_repetier.rs 3ce712f8ec2db07cc470d2190f64b1917279946e505a74e2d49dcefceb97383f
printers_repetier.rs 3f2f6a76d79d6d09e67c303fa628ef9f90f2b2cb71a0fe2b9d450bfcc8683c06
printers_repetier.rs 4d996fa3fdb1090965fb024e652b724675155b6123cc7f39ba09feb2ca768404
printers_repetier.rs 4dce18dd8907c55c7ec5c8c8f34da874793f1146e35d4bb21285ce013ae310fb
printers_repetier.rs 6c085ea0fbd621cfe91fd5861bad675f39689a7afe593a7800e4fa4009b8aae6
printers_repetier.rs 6c1c8921064f56c6b2efab2e804a9f28ca5d6e516fe7a289379818e0749d3db3
printers_repetier.rs 71a2452fdad0b0accda659b865858248960352c15d7095ccf4a80acbc9f6d2e1
printers_repetier.rs 72a7c25ad8b3baaf29124d60e027499d2bf6d62c5f536960aae18296fa7067a6
printers_repetier.rs 75da4d23397e04688ee7b6cbd7ff57684c2e7cb17ae62a961765837baad84bea
printers_repetier.rs 786ac08ee45106e5ddb236af29307658713469ab8adb9c29a466ed6776ed0e82
printers_repetier.rs 8e46530e3d44e5126d360465fe49cd3df8f45191f76f507fcdab6bae324a3788
printers_repetier.rs a6d9cfb5554c8dbcc85f9da6669a6e635f270e6c58ff14fc8ddab3141b90c2ae
printers_repetier.rs bb34dbe13667a7c68206859e8bfa7ce238388c17366a2a8d455c0079437a1dce
printers_repetier.rs c2db93b8daf2ab635619faf9385a27f7a3344275985ebc84863a79ef812c38a0
printers_repetier.rs c38905cd9f38e0bc281574b0512f31d2e1a1f5ff3d16118aa7cae0a5c04e142e
printers_repetier.rs d972c8d3c42fdf910af6575e148e99c0664a5df967fccf6b245354057162cca0
printers_repetier.rs f4ab54499abe259f83e3e8780b33427aa0f1c46c2a597d142b1ca5b1379958fb
printers_sliced.rs c61f4ed4d84b6afeae530df843ce496058e8de9a6a68479a984c3407563dcea1
printers_stop.rs 1f8a3ff9bd2564f0cc9c9125acc27e0da391eb78ee48d97ebe4ffb329564353e
printers_stop.rs 624bfd567ffd57f3e1698840af897685eb88f19fcb3919e51a2542bb3203495d
printers_stop.rs 6f4dd5a13de8d0301d49b2e147254fe5191cf4c8adf291b2653977d515413f27
printers_stop.rs 9f49d67b775a04ae59453f24307cac0f21fc652ada9a7a634ad0aef464333643
printers_stop.rs a80273bed5c4849cabc766fcae05de09d5cd6ba8ea5df5d077820fb53389ec60
printers_stop.rs c443cf570b7c6f9fb71add6e4444520b2cddfaa4c4df827edd31cb18fdc1c41c
printers_stop.rs ce0ee131c22644a26a7360c3b6d55ac38fc0975251a9a30c55f0c7a085a81f3f
printers_stop.rs d29266b353bee21aaed9cdccc7a7b81b7828c65d6bc3b52430ae969295936e93
printers_stop.rs ecd8b20bd8442d41f3b4d1ae1246382fa118248ce83cd6a8de3ae590b2dcd46c
projects/start.rs e1103bac668252026a8d3476a518363a4db196555129541e47350a85500a0074
proxy.rs 1716fb91b8502d8ab63b56d85b062fc5e6173fdc6556f12d8a4ab3901b2a180b
proxy.rs 353d3a6f85d391dedd3c3411595a71b8e16694235ab46a6f41e0b7f102ce84cb
proxy.rs 5799c225d8776dc179c4cab48184ab27a1f60bf707d1bb1d07f00f72ef66e026
proxy.rs 7f71466bd31bb02d071c4f6fab5f3b0f99d865be966e06c2eafd1f2e90f20b6b
proxy.rs a8dff80f2b76d60bd01ab96bb2386510bcb891bb67082964cf48f757420e5a7f
proxy.rs d1d24e676a8d7a0b8a41608d4f43665f5b18dd9310a6db6cb5e4751dbd3d6ce6
proxy.rs f0fbdf5bacc84f45790a75c50f0c55ceab91e2135a7ca6a349a724bca8c12e33
proxy.rs f4f0838c49aefbee5ccedadf70a1bf425295f3134d3b1000417fe9d74fe2dcb3
proxy.rs fdd4288d5b91420bcaa13307f1f253296127579d310f0272c22de556c1c44b87
prusalink.rs 05148ff8511da4a1951b3385a9e470196c2c7f889f8b57055e15d547c1f1d375
prusalink.rs 2eae3128d246b96d660bb6e11a4551de6fda38053cfcc4477cf65d29499b10de
prusalink.rs 5791a013bb5ed94e9f1023c5a24d820ed0b1c19b564ba1a4b670e82790bb9ea1
prusalink.rs 629d91e47d06215854dc34fd20d45337a985a63cbccb5db9fd26342db2490981
prusalink.rs 6ae7ad4ba935a2d4fd2a8f89f70e52804a5e3a75aa417560605d71e8b5122972
prusalink.rs 6c1c8921064f56c6b2efab2e804a9f28ca5d6e516fe7a289379818e0749d3db3
prusalink.rs 853d57a4b880f2322a1167813e60dd65c80cb0bd3e6b0cf4fbbb9789636982ba
prusalink.rs 939f75f250995656ae92ea1aa03151f2f9b6b16cb8d470e14260d8f49e1f874b
prusalink.rs a02352cb45c8612e1a45c9c12b5d3aee5de67380405b8101544e0dda796baf4b
prusalink.rs c35b9c2b886238acf4a25eb8bd93ca373448e6c398423422f5712d2b42c43988
prusalink.rs d925a257d4bfe3e5cf28277d7ac030fec38189d8e52fa4df2488e58f5fe2b0ff
prusalink.rs e0fbed8f2838d3c252af9278ecf71c5b47083eb1cfcb66371ed8ddf0cba41bcc
prusalink.rs eea3f1bdc3553d5770cae0cf382fc959c56319161ee5d79d4414035209c05ea8
prusalink.rs fb81479f4c5d863a09b750ab401c4050f027b14459743b158c5b566cf4085924
prusalink.rs fdb46877fea1cb1a68a9bbc94a52dc516e1ab27cb047462ed5a47922fb5bd268
prusalink.rs fef9ea1e06520921b665cf65e25ad4d5957e956f286b93ba25599a50c495db6e
queue.rs 05c0136e709a0451f774737d0d98039a7a96aaffe5b961a1201da6e31e895022
queue.rs 0606adef6f00f618575c5ccbc45dde44312fc68829a16678f941ba3d93d74b96
queue.rs 0ccf42b8fce1474e813dc7dc39aa37cc1092ac774af695605b61436489cce083
queue.rs 388231475534e0245c0f96422cb3c69f9e7b860baf90276e6e8e01753e691b9c
queue.rs 3c5bad077d56f4ca9d07aa88f59dbd49fedb0f3d452f4f4b5aed3aa66250654c
queue.rs 5791a013bb5ed94e9f1023c5a24d820ed0b1c19b564ba1a4b670e82790bb9ea1
queue.rs 6ad0061a3c277e3cbf1c4a33c95b4c0c42907bae6be37ca3f2b4c784062a0440
queue.rs 972b66bad3fd496108340e97cbe58f23947bb215172e5ef7fec4378d37903fb4
queue.rs aa0b20c4a353faa24716efeca1accae9bb62e0cbc0eb53040200015f514efbf3
queue.rs bd1e92831891ed41c7db9ad0da2b02cb61616a1f4af0e115ad215f86a46b3fad
queue.rs ce1801a372c847173298e9c041005cb2e2710cbc4c82797e19efc82be8b25a24
queue.rs eea3f1bdc3553d5770cae0cf382fc959c56319161ee5d79d4414035209c05ea8
queue.rs f83d71add102b387b2a5233ae77d7086ebf41c9ddaa0a419814cb09003771509
queue.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
queue_sliced.rs 0ccf42b8fce1474e813dc7dc39aa37cc1092ac774af695605b61436489cce083
queue_sliced.rs 820a1a8f93572d953215dbf78411b662566474a90f566890b915f3732c36fcb0
repetier.rs 0025f6e01bbcba3463a9758bb7047ba68239c1d2a2b1698b282bf5c9aca23683
repetier.rs 07dcb28f3d8ba8ad4c79c51d09c7082b3e0bab0ef6b61a06eb5ca1dc01b9161e
repetier.rs 07f0b3c57293feb82bfb7670542c93479b9b0905b98282deecf4e523b8faf0e4
repetier.rs 0e16fd23aa36ff0d42265a0240090ebb289bd692214adeedc7a30926f1f8105b
repetier.rs 0ec846d045d10a0e79c5de8d9c07406215b1f92f71575acb68cd2acdb6e0a72b
repetier.rs 113be0e7003398a62e3790bddf8f6f91319d7698a11c93089f3da636cadc676d
repetier.rs 5a574b861c6f04d5e616efaedde90b02edc423390c85316ea39887ec0a02efc1
repetier.rs 84b0a590bd8c94dfe623c4eeb510374cbbc86214f34fe4786f0ce64b9cbd1724
repetier.rs b4baa36e46d667882e5341494bbb75df1350a9d785cdbc021ed6d4b4253c253d
repetier.rs bdd089465a7ee98141b4e0120385bd33df11ff539b9499ced1a29015a032a27f
repetier.rs ecbdf18fa808706c1ff5784516abffb49850ff563f288ed04da2555da475fbb9
safety.rs 45a72f03f2eea0babc1d88c44ff373cdfa9ddaf2646fcde93ea87207da26369c
safety.rs ed201c8c5f17dad23335bd7f0d14b0b6ba7778e79146316fe9e11b9d00f60370
safety.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
server.rs 2d5880b2c7bdc1b747e41832d7c1d256b9ea20a8c8ec513152c2f7be60cda2d6
server.rs 5791a013bb5ed94e9f1023c5a24d820ed0b1c19b564ba1a4b670e82790bb9ea1
server.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
simulated.rs 0b24a30cfff5d11964a1c880d5818cb26f62a98f6c197a6adb64a66e55b0f87f
simulated.rs 0dc2b02671c23e2691759de153352a6975c9e458dd21024553917ee66b9e0e07
simulated.rs 12e427e7ce9c17752c0af1a983778a0985e3aaf32f44162a1903c20d7b072136
simulated.rs 610c5a696abe85d94dc8861e22d65443a25d34ae26e90961279c8943ac45d315
simulated.rs 648caa6a90d314bd4a8f0c601f3a115cda2b56a3854d9d6516849e2805db76b3
simulated.rs 95f71387259f903c7b14bf2a06e66000c75a72b73f95d7ecc3a7475a25f7432c
simulated.rs 9b21535bd3853c2fc24f217caf308498eff8ab09e4e793f43f41ec38f751fb1e
simulated.rs f2ca601e47783528def15f63e68eb9a1e441f419872f09e2038256389dda4920
sliced_model.rs 1e93407d0d49695ddb7b31e6f98ec4ce662f69d70933faa1e8c73d3f4ecbf15d
sliced_model.rs 22394b67cb11d4a43d22bb72f300906983bcc584ecdb808af6f93ef140146a50
sliced_model.rs c132f48e6b233a7e1e2d5b3a8ba56266f09cd1ec749b9bce0db295d1f4ffff3d
sliced_model.rs d61962b1a7a9fd18a1fe8d231f577d1e72b451642d236f5b8cc80b5f548368a8
slots/mod.rs e1103bac668252026a8d3476a518363a4db196555129541e47350a85500a0074
slots/review.rs c37adabf1fb4d522748bbd186852b0d9ab29099b4b869dba1957db3f448463a5
slots/start.rs efad9315e8491b1906e34718c389e5fb749a8341e3b7b666d4e3a24f17e11d84
snapmaker.rs 9432aca305390d9637a2f85055d432d5e23630e9d75a90cffedb8149a0ebccde
spools.rs 2b4d4a575f775769ebe2d1aa161678767582d067b722f27d709d7104e8d95e2a
spools.rs 66c3f9e26229b0b5d7c1c1c13a17e5f8aed245fe053fb8c6bd2fe8dbe29a7cb5
spools.rs 6a1afd8c1426aeb70d8d18b844b42980eb5840ac1108e004508317abd8211750
spools.rs ab2a382975d336948939725e0418bbb4699aa695a4aeaf5dd53bad0c8d38bc4e
spools.rs d3de2151003bda2dff474246d6b4db09dbb84d4f40e0bc1e5b73832db8a9745b
spools.rs dce52f5e7c89691c99702f4f018ba37052fe372edf24ecfe5b3d064cd0547ea9
spools.rs eea3f1bdc3553d5770cae0cf382fc959c56319161ee5d79d4414035209c05ea8
stop_deadline.rs 5c1f21e548c74cf4c263bd2cf558acff431b5b42dfed09854649161c73a41f2d
stop_deadline.rs 6add5b03dfe54add857c2cdff6d4372c93a32f27c668f8beea529ffc7890d9db
stop_deadline.rs 78b927770f3feb341539e1503efd76ff5827cb3a48c18af2661dc1560247e0f3
stop_deadline.rs fd7c9cc4df608dd1da7acc538b58e5952b6872d429aba40e8c9a02455928ccc1
end-not-sent-boundaries -->

## Printer Stop and staged file cleanup

`POST /api/v1/printers/{id}/stop` stops the freshly challenged live execution, including
work started from a printer screen or another client. Request a `stop` challenge without
`job`; show its summary including the live name, identity, state and progress. Stop is
available in printing, paused, attention, busy and error when `job_id` names a live job. The
summary says when the job's name is not known. An identity kept from a job that already ended
is not a live job; on Moonraker, a busy or error state whose history record is no longer
`in_progress` has `job ended` added to `detail`. A PrusaLink `ERROR` with a job id can still be
stopped, because the printer may still hold that job.

Stop is also refused, with `"sent": false` and nothing sent, while a Duet is `cancelling`,
`simulating`, `starting` or `updating`, or OctoPrint is copying a file. The message says which:

- `The printer is already cancelling this print. Nothing was sent; if it does not stop, use the printer's own controls.`
- `The printer is simulating this file, not printing it. Nothing was sent; end the simulation with the printer's own controls.`
- `The printer is starting up. Nothing was sent; read fresh status when it is ready, or use the printer's own controls.`
- `The printer is updating its firmware. Nothing was sent; let the update finish, then read fresh status.`
- `The printer is copying a file, not printing. Nothing was sent; cancel the transfer in OctoPrint if you need to.`

Stop requires no bed acknowledgement, and withdraws
clearance even if its result is [uncertain](print.md#words-used-here). Identity or name replacement refuses the
command; progress changes are allowed. The backend rechecks the identity before sending.
Success returns fresh Printer JSON and, where Print stops a tracked job through that job's own
Cancel, updates it to its confirmed cancellation. On Duet, OctoPrint and Moonraker while busy
or in error, Stop does not change the tracked job: a later read of the job records what the
printer then reports (`ended` on Duet, `failed` on OctoPrint, `cancelled` on Moonraker). Reading
a job never removes its staged file. External jobs are not added to the prepared-job list.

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
| `GET /api/v1/queue` | No body | 200, entry array in FIFO order. With `?details=true`, each entry also has [details](#queue-details) |
| `POST /api/v1/queue` | `{"job":"JOB_ID","target":"any","profile":null,"kind":null}`, optionally with `"copies":20` | 201, entry; with `copies`, an array of the new entries |
| `DELETE /api/v1/queue/{id}` | No body | 204, membership removed; job records retained. With `?copies=unstarted`, 200 and an array of the removed entries |
| `POST /api/v1/queue/{id}/move` | `{"position":0}` (zero-based, within queue) | 200, ordered entry array |
| `GET /api/v1/queue/plan` | Query: `clear_minutes` (0–1440, default 10), `away` (local HH:MM-HH:MM), `suggest` (boolean) | 200, read-only forecast; 400 for invalid options or capacity; never dispatches |
| `GET /api/v1/queue/proposals` | No body | 200, proposal array in FIFO order. With `?details=true`, each proposal also has [details](#queue-details) |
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
| `copy` | object | Optional; present when one request queued several copies. See [Several copies](#several-copies) |
| `file_model` | string | Optional; the first printer model that an already sliced file names. Present only when the entry may go to other printers than the job's. See [Already sliced jobs](#already-sliced-jobs) |

### Already sliced jobs

For a job with `estimate.sliced: true`, set `target` to the job's `printer` to keep the file on that
printer. `any`, or the id of another printer, lets it go to other printers too, and the entry then has
`file_model`. That needs a file that names a printer model; `POST /api/v1/queue` returns 409 for one
that names none, and for a `profile`. Copies work as below.

Such an entry is proposed to another printer only if the file passes that printer's checks and the
two printers are identical: the same kind and configured model, nozzles, bed, filament, and
firmware, and the plate type that the file names, as listed in
[Sliced files on several printers](farm.md#sliced-files-on-several-printers). Anything unknown is
refused, never assumed, and both printers must be readable. When a printer cannot be reached, the
entry is not proposed. For a `target` other than `any`, the proposal's `reason` says what is missing
or differs. The confirmation request compares both printers again, prepares the same bytes, and the
same plate, as a new job for that printer and checks them; the new job has its own preview image,
and a confirmation for the original job does not start it. Start checks that printer's setup once
more. An entry whose original printer was removed from the configuration waits with a `reason`.

### Several copies

`copies` in `POST /api/v1/queue` queues a prepared job 1 to 100 times. Other numbers return 400.
The first entry uses the given job. Each other entry gets a tracked job of its own, with its own
job id, review, and history record; the jobs share one set of uploaded and sliced files. Every
rule below applies to each entry on its own: it needs its own confirmation and bed check, and
its job is started at most once. A copy for a different printer is prepared for that printer first.

The reply is an array whenever `copies` is present, even for 1. Without `copies`, one entry is
added and returned as an object.

Either all copies are added or none. If the queue has too little room (503), too many jobs are
saved (503), disk space is short (503), or a save fails (500), the queue stays as it was. After a
restart in the middle, the queue holds all of the copies or none.

With more than one copy, `copy` in each entry holds:

- `number` (integer): which copy this is, from 1.
- `of` (integer): how many copies were added together.
- `batch` (string): an id shared by those copies.
- `label` (string): job name and numbers, for example `bracket.3mf, 3 of 20`.

The numbers do not change when other copies leave the queue.

`DELETE /api/v1/queue/{id}?copies=unstarted` removes every copy from the same request as entry
`{id}`, except entries with `attempted: true`. It returns 409 if only attempted copies are left,
and 400 if the entry is not one of several copies. Shared files are deleted when the last job
that uses them expires; queued, printing, and paused jobs do not expire.

### Queue proposal fields

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Queue entry id |
| `printer` | string or null | Proposed compatible printer id |
| `reason` | string or null | Explanation when no printer is proposed |

### Queue details

`?details=true` on `GET /api/v1/queue` and `GET /api/v1/queue/proposals` adds these optional
fields to each entry or proposal, so a list of 5,000 entries needs one request. Without it, or
with `details=false`, the reply is unchanged. Any other value returns 400.

| Field | Type | Meaning |
|---|---|---|
| `name` | string | Job name; for one of several copies, the same text as `copy.label` |
| `estimate_seconds` | integer | Estimated print time of the prepared job, in seconds |
| `bed_check` | string | Printer id. Once this printer's bed is checked and acknowledged, the entry can be proposed for it |
| `maybe_started` | boolean | Present only with the value `true`: dispatch was attempted, so the part may have been started |

A field is left out when it is unknown, for example when the tracked job is gone. A missing
job, or one that is slow to read, never fails the list.

`bed_check` in the queue list comes from the last status read of each printer, because the list
reads no printer. Proposals read every printer first. Each printer is named for one entry only:
the one that would get it next. It is a hint for people; dispatch still makes every check itself.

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
against the original preparation. Absent presets must match absent presets. Printers using
Cura must also share its engine path, definition, and ordered settings paths. Optional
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
the confirmation under the ordinary single-use rules. Queue refusals before a new backend
attempt and confirmation-time file-read failures include `sent: false`. An entry whose Start
was already attempted is refused without it, because that earlier Start may have reached the
printer; its attempted reservation stays. It checks controls and bed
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
and filament_mm fields; FLAVOR adds no report field. A job for a Cura printer that sets
`printer_profile`, `print_profile`, or `filament_profile` is refused with 409. On a real printer,
Start is refused after a change to the Cura files. See [the guide](print.md#slicer).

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

### Read-only file inspection

| Route | Request | Response |
|---|---|---|
| `POST /api/v1/inspect` | Raw UTF-8 text G-code, at most 8 MiB; no multipart | 200 inspection report; 413 body too large; 422 unreadable or over inspection limits; 503 inspection busy |

This route needs no printer, creates no job, persists nothing and sends no machine
commands. A separate single-worker admission limit rejects concurrent inspections
without queuing them. Parsing runs on a blocking worker. Request body buffering
is capped at 8 MiB. Line, warning and metadata limits match command-line
inspection. Binary and archive requests are not supported yet on this route.
The additive report fields are `settings`, `plates`, `preview_present`, `lines`,
`layer_count`, `extruded_min`, `extruded_max`, `highest_speed_mm_s`, `acceleration`,
`travel_mm`, `extrusion_mm`, `estimated_motion_seconds`, `events`, `warnings`,
`start_commands`, `end_commands` and `limitations`. Events contain line, layer,
estimated motion seconds and command; warnings contain the first line, the count of lines and the message.
Bounds are null until positive extrusion is observed. Estimates do not establish
printer readiness, measured temperature, or permission to start.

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

### Health report fields

`GET /healthz` returns these fields:

| Field | Type | Meaning |
|---|---|---|
| `service` | string | `dutchman-print` for this service |
| `api` | integer | Job API version, currently 1 |
| `version` | string | Service package version; absent on older services |
| `last_save_failed_at` | integer | Optional Unix seconds of the latest state-save failure |

## Doctor command report

`doctor` is a standalone read-only CLI command, not an HTTP action or new route.
See [When something doesn't work](print.md#when-something-doesnt-work) for checks,
limits, incomplete results, privacy and report export. It never consumes a machine
confirmation or sends a machine command. No new not-sent refusal is introduced.
The `data-folder.care` check reads and validates `care.json` without changing it or
acquiring care/history locks; damage, oversized data and unreadable files are broken
checks. Doctor also validates statistics, spool, MQTT discovery, bounded message, cost snapshot, and retained-file index
state files without recovery or copying their contents. A statistics recovery marker
warns that older totals may be incomplete. MQTT credentials and message tokens are
excluded from report text, including version strings returned by slicer wrappers.
The ordinary config check includes inspection's `printers.file_setup` fields.

The existing `GET /healthz` success object gains `version` (string), the running
service's package version, alongside `service`, `api` and optional storage health
fields. Older services without this field remain readable; doctor reports their
version as unknown. No API schema version or existing field changes.

`doctor --json` has the following additive schema (independent of job API v1):

| Field | Type | Meaning |
|---|---|---|
| `schema` | integer | Doctor report schema, currently 1 |
| `version` | string | Doctor command package version |
| `checks` | array | Checks in config, computer, slicer, printer, service order |
| `first` | integer or null | Zero-based index of first broken check, otherwise first incomplete check |
| `ok` | boolean | No check is known broken; incomplete checks may remain |

Each check has:

| Field | Type | Meaning |
|---|---|---|
| `name` | string | Stable ordinal subject and check label; never a configured identity |
| `result` | string | `fine`, `look_at_this`, or `broken` |
| `sentence` | string | One sentence describing the observation |
| `next_step` | string | One action to take next |

Text reports saved by `--report` use the same checklist and aliases as console and
JSON output. They have private permissions and never overwrite an existing file.
A failed export is an operational error (CLI exit 1); broken checks still produce
the full JSON report and exit 1. Unknown or optional checks alone do not fail the CLI.
## Terminal watch client

`dutchman-print watch` is a read-only client of the existing v1 routes: printer
list, `queue?details=true`, `history?limit=10`, and (only for `--until done:JOB`)
`jobs/{id}`. It sends GET only, uses the existing Basic authentication, and never
adds machine actions, routes, or schema fields. Status reads follow the farm page's
five-second active / thirty-second quiet pace, with no overlapping snapshot reads.
The optional printer `care_due` field is shown as advisory reminders.
Unknown fields are ignored. Failed sections are labeled stale; scripts require
fresh printer/queue reports for idle and a reported terminal job state for done.
Terminal text displays visible Unicode names with cell-aware clipping and neutralizes
controls and hidden formatting. The fallback for terminals without UTF-8 affects
text only; JSON names and all v1 fields are unchanged.
Local shell completion reads bounded local files only and adds no API routes.
See [terminal watch and shell tools](print.md#terminal-watch-and-shell-tools).

## Printer care

Care routes use the ordinary API authentication and origin checks. POST and DELETE
modify local metadata only, with no machine confirmation or printer connection.
Bodies are limited to 4 KiB. `POST /api/v1/care` accepts `printer` and `name`, plus
at least one of `hours` (positive number up to 1000000), `days` (integer 1–365000),
or `grams` (positive number up to 1000000000); `note` is optional. Names allow
1–256 bytes and notes 0–1024 bytes without control characters. Invalid inputs return
400 or 409, unknown task IDs 404, and unavailable care storage 500. The printer ID
must be configured when adding a task. Unknown JSON fields are ignored.

`GET /api/v1/care` returns `{"tasks":[...],"warning":null}`; `?due=true` includes
only due tasks. Each task entry contains the fields below. Add and done return
the task fields without `usage`, `due`, or `detail`. Done accepts `{}` to keep
the note, or `{"note":"Checked cold"}` to replace it. Removal leaves the
completion log intact.

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Opaque task ID |
| `printer`, `name` | string | Printer ID and task name |
| `hours`, `days`, `grams` | number/integer or null | Intervals; any one reaching its limit makes the task due |
| `last_done` | RFC 3339 string | Last completion, initially the time the task was added |
| `note` | string | Task's most recent note |
| `baseline` | usage object | Printer totals at last completion or creation |
| `usage` | usage object | Totals since that task's baseline |
| `due` | boolean | True at or beyond any configured interval |
| `detail` | string | Known hours, estimated grams, unresolved hours, and unknown filament jobs |

Usage objects contain `seconds` (known duration), `unknown_seconds` (unresolved or
missing-duration estimate), `grams` (estimated done-job grams), and
`unknown_grams_jobs` (count), and `unknown_duration_jobs` (count of jobs with neither a usable duration nor an estimate). Durations of done, stopped, cancelled and failed jobs
count as known; unresolved outcomes remain separate. Unknown time never silently
makes known hours due. Missing durations fall back to estimated time only in the
unknown bucket. Missing estimates cannot establish hours; discarded ready-file cancellations do not count as printing. Unknown filament use,
including partial prints, does not silently count as zero consumption. Days are
elapsed 86400-second periods using absolute timestamps; backward clocks add no
time or move a completion backward. See [counting limits](print.md#printer-care).

The log route returns objects containing `task` (ID), `printer`, `name`, `done_at`
(RFC 3339), and `note`. It keeps the newest 10000 completions across printers.
Suggest returns `{"note":"General habits, not any maker's instructions. ...",
"commands":["dutchman-print care add ..."]}` and saves nothing.

Printer list JSON gains `care_due`, an array of due names (left out when none are due).
Ready job `estimate.note` gains one advisory reminder, including in Start reviews.
Care never refuses a print or changes machine controls. Private care storage has
its own lock and bounded reads. A damaged or oversized store is put aside and
its warning appears in `care list` and the service log. Stop, Cancel and history
remain available, including if that recovery cannot write. Rotation and restart
preserve running totals under normal storage operation; discarded damaged totals
and records rotated away during prolonged care storage failure are unrecoverable.


## Farm statistics and metrics

`GET /api/v1/statistics` reads local state without polling a printer. The schema is additive in v1.
Dates, grouping and coverage match [stats](print.md#statistics). No request changes a machine.
It uses the same authentication and origin rules as history. Unsupported group names or malformed
query types return 400. Invalid ranges return 409; storage failures return 500. Unknown query keys
are ignored. History statistics metadata contains optional `material` (filament preset label),
`slicer` (public kind), and `reason` (approved exact reason); missing labels are unknown. Arbitrary
backend detail is not copied. Statistics adds no history CSV columns; configured costs may add their optional columns.
JSON gains only optional fields.

| Report field | Type | Meaning |
|---|---|---|
| `by` | string | Group dimension |
| `since` | string or null | Inclusive end-time lower bound |
| `until` | string or null | Exclusive end-time upper bound |
| `totals` | object | Count, done, failed, stopped, cancelled, unknown; timed, seconds, hours, success_rate, average_seconds, longest_seconds, estimated_weight_g, weight_samples, time_comparisons, real_minus_estimated_seconds |
| `groups` | array | Each has key and totals; deterministic key order |
| `busy_weeks` | array | printer, week (Monday UTC date), busy_seconds (interval union), observed_seconds (clipped week duration), share (0–1); retained history only |
| `findings` | object | reasons (outcome, reason, count, decreasing frequency); files (file, printers with key/totals); drops (printer, recent/previous totals for adjacent 14-day periods); retained history only |
| `estimates` | array | printer, slicer, samples, factor (median of successful real/estimated ratios, at least ten, capped 0.25–4); retained history only |
| `notes` | string array | Coverage, missing facts, group limits and damaged-archive recovery |

Success is done/count, including unknown outcomes in count, and null when count is zero.
Average, longest and weight are null without samples. Time differences are signed sums over
successful paired samples. Weight is estimated grams for successful prints, not consumption.
Only unfiltered totals/groups include evicted history. The checkpoint contains no individual old
jobs. Unknown fields in statistics.json are ignored; size is capped at 16 MiB and damaged copies
are preserved; a private statistics-recovery.json marker retains the gap across interrupted recovery. Stop and Cancel never acquire its locks or wait for its reads/writes.

`GET /metrics` is disabled by default (`server.metrics = false`); enable it in private config.
Authentication, allowed host/origin policy and no-store headers are the API's ordinary ones.
Content-Type is `text/plain; version=0.0.4; charset=utf-8`. Stable names:

| Metric | Type | Labels / meaning |
|---|---|---|
| `dutchman_print_printers` | gauge | state: idle, printing, paused, attention, busy, error, offline; last complete fleet status read |
| `dutchman_print_prints_total` | counter | outcome: done, failed, stopped, cancelled, unknown; lifetime recorded terminal counts |
| `dutchman_print_hours_total` | counter | No labels; known wall durations including pauses |
| `dutchman_print_queue_length` | gauge | No labels; queue entries including attempted entries |
| `dutchman_print_status_age_seconds` | gauge | No labels; seconds since the last complete successful status read for metrics; absent before the first |

A scrape gives status reads five seconds, retaining the prior snapshot on failure. Only one refresh
runs at once. Offline is an observed state, not proof that the printer is idle. Scrapes never send
machine commands. No metric label holds a filename, job, material, private address or printer name.
Counter resets can occur after deliberate state removal or damaged archive recovery; inspect the
statistics report's notes. Missing or unreadable statistics may fail the scrape, never the service.

### Optional outbound MQTT telemetry

`[mqtt]` adds no HTTP route and changes no API v1 response or machine-action refusal.
The read-only publisher described in [Home Assistant and MQTT](print.md#home-assistant-and-mqtt)
exports printer reports, queue length and the latest history record independently of HTTP
requests. Incoming MQTT packets never authorize or dispatch actions. MQTT delivery is
best effort and must not be used as fresh machine confirmation or bed-clear acknowledgement.

MQTT printer status fields (these do not change HTTP API v1):

| Field | Value |
| --- | --- |
| `state` | Last observed printer state. |
| `detail` | Last observed state detail, or null. |
| `progress` | Last observed percentage, or null. |
| `seconds_left` | Last observed remaining seconds, or null. |
| `expected_end` | RFC 3339 finish estimate based on the last good read, or null. |
| `job_name` | Job filename without directories, or null. |
| `nozzle_temperature` | Last observed nozzle temperature in °C, or null. |
| `bed_temperature` | Last observed bed temperature in °C, or null. |
| `needs_clearing` | Last observed bed-clearance requirement, or null. |
| `last_read_at` | RFC 3339 time of this printer's last good read; omitted until known. |

The retained per-printer `availability` topic is `offline` until the first good read and
after 60 seconds without one, then `online` at the next good read. Changes appear on the
next publication; broker delays can delay delivery. Discovery requires both this topic
and the farm's existing last-will availability topic. Last observed values stay retained while unavailable. The MQTT feed
shares service reads, with at most one startup read and at most four refreshes a minute when a
printer lacks a current reading. History contents are reread only after a file change.

### Phone messages

Message delivery adds no service routes. It consumes finished history, attention changes
and saved queue-empty transitions using separate capped private state. It never sends
Start and machine actions never wait for it. See [Messages on your phone](print.md#messages-on-your-phone).

`config-check --json` gains the following additive field; existing fields are unchanged.

| Field | Type | Meaning |
|---|---|---|
| `messages` | array of objects | Safe configured destinations, without addresses, credential paths or tokens. Absent when none is configured. |
| `messages[].kind` | string | ntfy, discord, slack, telegram or webhook. |
| `messages[].events` | array of strings | Selected event names. |
| `messages[].printer_filter` | boolean | Whether an exact printer filter is set, without exposing its value. |
| `messages[].quiet` | string or null | Quiet-hours range in local time. |
| `messages[].per_hour` | integer | Rolling-hour logical message limit. |
| `messages[].preview` | boolean | Explicit consent to send an existing preview PNG outside the computer. |

### Queue plan fields

The plan reply has `current`, nullable `suggested`, `seconds_saved`, `changes_saved`,
and `moves` (existing queue move commands, in execution order). Each plan contains
`entries` (`id`, nullable `printer`, `start`, `end`, `reason`), `printers` (`id`,
nullable `free_from`, `reason`), nullable `done`, `at_least_until`, and `changes`.
All timestamps are UTC RFC 3339 strings. Null means unknown, never a guessed duration.
The snapshot includes waiting entries only. Attempted entries are never reordered.
A suggestion is offered only when both totals are known and it finishes no later.
Away windows use the server local time zone, over a bounded 31-day horizon; beyond
that horizon starts are unknown. Calendar lookup failure refuses only the plan.
Prints can finish during away hours;
bed clearing starts when attendance resumes and must fit entirely in attended time.
Repeated local minutes are included twice; skipped minutes are absent. Equal choices
keep queue order and printer configuration order. Forecasts use the service clock and
have a ten-second deadline. Matching and calculation do not hold the queue lock.

| Field | Type | Meaning |
|---|---|---|
| `current` | object | Forecast in current queue order; plan fields below |
| `suggested` | object or null | Advisory alternative with the same plan fields; absent alternative is null |
| `seconds_saved` | integer | Known completion-time improvement in seconds |
| `changes_saved` | integer | Fewer material changes in the suggestion |
| `moves` | string array | Existing queue move commands, never executed by planning |
| `entries` | object array | Waiting entries in this plan's order |
| `entries[].id` | string | Queue entry ID |
| `entries[].printer` | string or null | Matching printer, otherwise unknown |
| `entries[].start` | string or null | Estimated UTC start time |
| `entries[].end` | string or null | Estimated UTC finish time, using the bound review when present |
| `printers` | object array | Printer availability after the plan |
| `printers[].id` | string | Configured printer ID |
| `printers[].free_from` | string or null | Next known free time in UTC |
| `printers[].reason` | string or null | Why availability is unknown or needs attention |
| `done` | string or null | Known UTC completion time of the whole plan |
| `at_least_until` | string | Latest known UTC finish, even when total completion is unknown |
| `changes` | integer | Known material changes |
| `entries[].reason` | string or null | Queue's saved refusal when no printer fits, otherwise a material mismatch or unavailable time explanation; `No estimate.` for a missing duration |

At most 1,000 entries, 1,000 printers, and 10,000 entry-printer combinations
are accepted. The combination limit is checked before per-printer compatibility reads.

Plan refusals (nothing is sent):

| Message | Next step |
|---|---|
| Plan timed out while reading the printers and the queue. Check slow or unreachable printers, then try again. | Look for a slow or unreachable printer. |
| Plan capacity exceeded. Use at most 10,000 entry-printer combinations. | Reduce the queue or printer list. |
| Use clear minutes from 0 to 1,440. | Correct the clearing time. |
| Plan time is out of range. Check the server clock. | Correct the server clock. |
| Plan capacity exceeded. Use at most 1,000 entries. | Reduce the queue. |
| Plan capacity exceeded. Use at most 1,000 printers. | Reduce the printer list. |
| Plan capacity exceeded. Use at most 1,000 entries and printers and 1,440 clear minutes. | Reduce the inputs. |
| Use an away window HH:MM-HH:MM with different times. | Correct the window. |
| Cannot read the server time zone. Configure its local time zone and try again. | Configure the server time zone. |

### Local check cost object

The local `check --prepare --json` report adds optional `cost` when `[cost]`
is configured. This does not add an HTTP route. The object contains `currency`,
`filament`, `power`, `machine_hours`, `failed_prints`, `total`, `missing`, and
`notes`. Each monetary value is an integer millionth of the currency; missing
parts are null. `total` is exactly the sum of non-null parts and can be partial.
`missing` names unavailable prices and measurements. `notes` explains assumptions such as an unknown material split. Without `[cost]`,
the field is omitted. Prepared jobs also include it as `estimate.cost`; while
the history is being written, a reply can leave it out. History
records include a saved `cost` loaded independently of the journal. Saved costs
are never recalculated at read time. Non-successful outcomes scale known parts
by the last observed progress, marked `estimated`; unknown progress is named.
A cost file is capped at 64 KiB, 64 material entries, and 256 missing inputs or
notes. Unknown saved fields are ignored. Cost-file errors do not fail history
or machine actions.


### Cost fields

Amounts are nonnegative integer millionths of `currency`. Parts are truncated
before summing. Missing parts are null; `total` includes known parts only.

| Field | Type | Meaning |
|---|---|---|
| `currency` | string or null | Configured currency; never assumed |
| `filament` | integer or null | Known filament cost; may be partial when a filament price is missing |
| `power` | integer or null | Estimated electricity cost |
| `machine_hours` | integer or null | Estimated machine wear cost |
| `failed_prints` | integer or null | Configured surcharge on the known parts |
| `total` | integer | Exact sum of non-null parts |
| `missing` | array of strings | Unavailable measurements and prices |
| `notes` | array of strings | Assumptions and limitations |
| `materials` | array | Optional per-filament breakdown; absent when empty |
| `estimated` | boolean | Optional; true for a non-successful outcome scaled by last known progress |

### Filament measurement fields

| Field | Type | Meaning |
|---|---|---|
| `profile` | string | Optional filament profile name |
| `material` | string | Optional material name |
| `milligrams` | integer | This filament's measured weight, not a guessed share |

### Material cost fields

| Field | Type | Meaning |
|---|---|---|
| `profile` | string | Optional filament profile used for price selection |
| `material` | string | Optional material used for price selection |
| `milligrams` | integer | Weight of this filament |
| `amount` | integer | Optional known filament cost in currency millionths |

### Local cost report fields

`cost --json` has no HTTP route. Dates are inclusive; all retained history
records in the selected interval are considered. Currency groups never mix.
The report leaves unsaved costs unpriced unless `--with-current-prices` is set.

| Field | Type | Meaning |
|---|---|---|
| `groups` | array | Totals grouped by printer, month or material and currency |
| `unpriced_jobs` | array of strings | Named jobs without an available cost; length is the count |
| `current_price_jobs` | array of strings | Named jobs explicitly recalculated with current prices |
| `notes` | array of strings | Report assumptions, including material grouping and current prices |

### Cost group fields

| Field | Type | Meaning |
|---|---|---|
| `group` | string | Printer, UTC year-month, material, or unallocated parts |
| `currency` | string | Optional currency; unknown currencies remain separate from named ones |
| `jobs` | integer | Jobs contributing to this row; material rows may share a job |
| `total` | integer | Checked sum in currency millionths |
| `estimated_jobs` | integer | Jobs with scaled or unknown progress |
| `current_price_jobs` | integer | Jobs recalculated with current prices |
| `incomplete_jobs` | integer | Jobs with missing measurements or prices |

### Local quote fields

`cost quote --json` runs only the local slicer. Margin is a markup, applied
once after multiplying unit cost by copies, truncated to currency millionths.

| Field | Type | Meaning |
|---|---|---|
| `printer` | string | Configured printer whose local slicer and prices were selected |
| `copies` | integer | Number of copies, from 1 to 1000000 |
| `margin_percent_millionths` | integer | Markup percentage in millionths of a percent |
| `unit_cost` | object | Preparation cost for one copy |
| `cost` | object | Cost for all copies before markup |
| `margin_amount` | integer | Markup in currency millionths |
| `total` | integer | Cost for all copies plus markup |

### Optional history cost CSV columns

When any selected record has a cost, these columns follow `estimate`. Otherwise
the existing header is unchanged. Missing values are empty cells; all text
columns use the existing spreadsheet formula guard.

| Column | Type | Meaning |
|---|---|---|
| `cost_currency` | string | Saved currency |
| `cost_total` | integer | Saved total in currency millionths |
| `cost_filament` | integer | Saved known filament part |
| `cost_power` | integer | Saved power part |
| `cost_machine_hours` | integer | Saved machine wear part |
| `cost_failed_prints` | integer | Saved surcharge part |
| `cost_estimated` | boolean | Whether a non-successful outcome was estimated |
| `cost_missing` | string | Missing measurements and prices, separated by semicolons |

## Plate preparation

The existing `POST /api/v1/jobs` route also prepares one plate from model files. No new
route or machine action is introduced. Raw STL/3MF uploads use the query fields below;
multipart uploads use plain text fields and repeated `file` fields (1–32 files).
Single-file requests without plate fields keep their existing behavior. For several model
files, send a plate field such as `per_plate` before the second file; without one, a second
file is refused as before. The entire upload shares max_upload;
plate processing additionally caps source files together at 64 MiB, instances at 200,
and processing at five seconds per phase. Work runs outside printer and action locks.

| Field | Type | Meaning |
|---|---|---|
| `per_plate` | integer | 1–200 repetitions of each input model, default 1; not job executions |
| `fill_plate` | boolean | Default false; add complete groups until the next group cannot fit, up to 200 parts; cannot combine with per_plate greater than 1 |
| `spacing` | number | Millimeters between model brim rectangles, default 2 |
| `brim_width` | number | Millimeters reserved on every side of a model; for several parts, omission uses the known resolved preset brim. A typed width must be at least the known brim. If unknown, supply a width, including 0 as an explicit decision. Does not set a slicer brim; one-model plates still default to 0 |
| `margin` | number | Millimeters reserved inside the bed edges, default 5 |

Spacing, brim width and margin must be finite numbers from 0 to 1000. Bed geometry comes
from the selected printer's build_volume, build_volume_origin and keep_out configuration.
Malformed geometry and unsupported files are refused before backend preparation, with
409 and the ordinary error object. Unknown bed size says what to set. Unsupported project
settings, external resources and sliced files give export advice. No Start is sent.

A generated plate gains `estimate.parts` and a review note saying how many model instances
it contains. Multi-part plates also report `estimate.brim_width` and `estimate.brim_width_source`
(`typed` or `preset`); the preview, placement rectangles, fit refusal, and review note use this
same reservation. Omitted widths use the selected job print preset, including per-job profile
overrides and inherited values. Unreadable presets, missing inherited values, automatic brims,
and Cura expressions are unknown and require an explicit `brim_width`. A typed value smaller
than a known brim is refused before slicing, with both widths and advice. An explicit 0 is
accepted when the brim is unknown. Single-model plates keep their previous behavior.
The existing estimate seconds, filament and layers cover that entire plate;
the simulator retains its size-based demonstration estimate. Names, base materials and
color groups remain in the generated model. More 3MF extensions are not supported yet.
The optional bounded `Dutchman/plate.json` marker ignores unknown JSON fields; it contains
`parts` and optional `brim_width` and `brim_width_source`. It is read during preparation,
never during Stop or Cancel. An unreadable marker is ignored, and a damaged model cannot prevent the service from handling controls.

For these jobs, queue `copies` counts model instances, not plates. It must be a whole
multiple of estimate.parts, with 1–100 executions; omission means one complete plate.
Labels identify part ranges while copy.number/copy.of still identify executions. Target
must name the original printer, not any; prepare again to place on another bed. Partial
plates and automatic redistribution to other beds are not supported yet. Existing Start,
Cancel, Stop, fresh confirmation and bed-clear requirements apply to each execution.

Repeat queue copies use the same whole-plate count as queue addition: omitted `copies`
means one whole plate; explicit counts are total parts, with no partial final plate.
A bound queue forecast uses its reviewed job's duration and material. Forecasts never send
a machine command, consume a confirmation, or release an uncertain Start reservation.
## Local backup and restore

`backup create`, `backup check`, and `backup restore` are local commands, with no HTTP
routes. See [Back up](print.md#back-up) for container limits and config redaction.
Creation uses the storage upload and total data limits (200 MiB and 10 GiB by default).
The library's `backup::create_with_storage` accepts the caller's `StorageConfig`; standalone
creation uses the defaults. Creation, checking, and restoring stream opaque payloads with a
64 KiB buffer. Readers use fixed ceilings of 64 GiB per file and 1 TiB total, independent of
index values. Only interpreted records are buffered, with separate state and history caps.
Top-level `*.lock` and `*.new` files are omitted before opening. Result logs, `inbox-*.json`,
and `care.json` are labeled `state`; unknown regular files remain `unrecognized`.
Restore resolves parent links and pins the resolved directory for staging and publication;
only the final target must be a new name or an empty folder without a link.
After success, the command warns that jobs printed since the backup are waiting again,
that the queue must be checked, and that nothing starts by itself. No report fields change.
Restoring a data folder counts as a service restart: bed clearance is lost, confirmations
must be issued again, and queue `attempted` marks remain. Restoring never sends Start,
Stop, or another printer action. Clients must reconcile tracked jobs using fresh status.

The local `backup check --json` report has the following fields. These are not additions
to job API v1 responses.

| Field | Meaning |
|---|---|
| `format_version` | Backup container version, currently 1 |
| `print_version` | Print version that created the backup |
| `created_at` | UTC RFC 3339 creation time |
| `source_data_dir` | Original data-folder path for relocating saved local job paths |
| `source_data_dir_given` | The same folder as it was given to Print, only when that is written differently, for example through a link |
| `files` | Array of index entries: relative `name`, byte `size`, SHA-256 `hash`, and `kind` |
| `reenter` | Config setting names that must be entered again; no credential values |
| `jobs` | Number of tracked service jobs |
| `queue_entries` | Number of service queue entries |
| `history_records` | Number of history records |
| `history_from`, `history_to` | Earliest and latest history end times; omitted when empty |

File kinds are `state`, `job files`, `configuration`, and `unrecognized`. Unknown fields
in the index are ignored. Absolute paths, traversal, links, duplicate names (including
case differences), unsupported container versions, oversized payloads, trailing bytes,
and wrong hashes are refused before restore writes any file.
## Watched folders

`GET /api/v1/folders` returns an array of watched folder reports in config order. No body
or confirmation is needed. It uses the service's normal authentication and origin checks.
There are no mutation routes. With no `[[folders]]` config tables it returns `[]`.
The response is cached and never reads an export folder or a printer. It remains readable
when private saved jobs or inbox state cannot be read. Folder paths are never returned.
Folder ingestion uses the same preparation and queue-add checks, limits and history as
manual queue ingestion. It sends no Start, confirmation, or bed-clear acknowledgement.

### Watched folder fields

| Field | Meaning |
|---|---|
| `folder` | One-based config-order number for this service configuration |
| `name` | Folder name only, without its parent path |
| `last_look` | Optional Unix seconds of the last completed folder listing; absent before a successful look |
| `waiting` | Array of file names settling, reading, or waiting to retry a temporary failure; checked afresh after restart |
| `waiting_reasons` | Optional array of file names and current reading or temporary retry reasons; absent when empty. Each element has `name` and `reason` as described below |
| `queued` | Array of recently accepted file names, including persisted receipts; acceptance does not mean a job has started or remains in the queue |
| `refused` | Array of refused file names and reasons, described below |
| `message` | Optional current folder problem and next step; absent when the folder is available |

### Watched folder waiting reason fields

| Field | Meaning |
|---|---|
| `name` | File name only |
| `reason` | Current read or temporary failure reason and next step; retries use growing pauses from three seconds up to three minutes, without a refusal note |

### Watched folder refusal fields

| Field | Meaning |
|---|---|
| `name` | File name only |
| `reason` | Why the file was refused and what to do next; retried when size or modification time changes |

Each look examines at most 4,096 directory entries, accepts at most 256 files, and never
recurses. Listing keeps a two-second deadline. Up to four independent reads per folder
continue while bytes arrive and cancel after five seconds without progress, without
waiting for a blocked disk thread to exit. Completed reads supply size, time and file
identity checks for moving, without another content read. Files are capped at the smaller of the upload limit and 200 MiB. A folder keeps
at most 1,024 private records and 2 MiB of serialized state. Duplicate receipts use the
original name and content hash, including across restarts and failed moves. The private
record name uses the resolved folder path, so aliases to the same folder share receipts. Moving an
export re-arms its name for an intentional new copy. With `done = "keep"`, removal must be
observed before the same name and contents count as a new copy. Damaged or unreadable state
stops that folder's imports; it never disables machine controls. See
[Watched folders](farm.md#watched-folders) for configuration and recovery.

### Watched folder config-check notes

The local `config-check --json` report adds this optional field. Notes do not make the
configuration invalid; missing folders, duplicate paths, and data-folder overlap do.

| Field | Meaning |
|---|---|
| `folder_notes` | Optional array of access-permission notes for watched folders; absent when there are no notes. Anyone with write access can add jobs, but cannot start them |
## Human print results

These additive v1 routes record a person's inspection of a resolved, ended execution.
They send no printer command and never change history outcomes, queue membership or bed
clearance. They inherit the other API routes' Basic login, no-store responses, request
handling limits, own-host checks and write-origin checks. POST requires JSON (not a form),
is capped at 4096 bytes, and rejects unknown request fields. A result is not a machine
action and needs no machine confirmation. These routes do not run expiry or cleanup.

| Method and path | Request | Success |
|---|---|---|
| `GET /api/v1/results` | Optional `printer`, `since`, `limit` query fields | 200, unjudged prints response |
| `GET /api/v1/results/summary` | Optional `printer`, `since` query fields; no limit | 200, quality summary |
| `GET /api/v1/results/{job}` | No body | 200, history record and all answers for its execution |
| `POST /api/v1/results/{job}` | Judgment JSON below | 201, saved answer |

`printer` matches the exact id; `since` is inclusive RFC 3339 end time. Encode `+` as
`%2B`. List is newest end time first; `limit` is 1–10,000, default 100. Invalid queries
or judgments are refused (400 for malformed queries/JSON, 422 for mismatched JSON types,
409 for invalid values). A job without an ended record, without a recorded start, or
with an unresolved outcome returns 409 with advice to wait and reconcile. Only `done`,
`failed`, `stopped` and `cancelled` executions with a start can be judged. Existing
history retention still applies. A job id selects its newest history execution; stored
answers match printer id, job id and exact start time together.

### Result judgment request fields

| Field | Type | Meaning |
|---|---|---|
| `verdict` | string | Required: `good` or `bad` |
| `count` | integer | Optional number of good pieces, 0–100000, no more than the known plate count |
| `reason` | string | Optional for bad: `didnt_stick`, `warped`, `layer_shift`, `stringing`, `wrong_size`, `poor_surface`, `nozzle_clog`, `ran_out_of_filament`, `damaged_while_removing`, `other` |
| `note` | string | Optional plain text, at most 1024 UTF-8 bytes, no control characters |

A good verdict means every piece is good; a reason or a partial count is refused.
Bad with a count equal to a known plate count is refused. Without `count`, good uses the
known plate count, otherwise leaves count unknown; bad uses zero. Unknown fields in
saved lines are ignored, allowing future additions. POST adds an answer, including
corrections; retention can compact older answers as described below. No idempotent retry is implied; a lost reply can be checked with GET.

### Result answer fields

| Field | Type | Meaning |
|---|---|---|
| `printer` | string | Printer id of the history record |
| `job_id` | string | Job id of the history record |
| `started_at` | string | Exact execution start time from history |
| `recorded_at` | string | Time this answer was saved, UTC RFC 3339 |
| `verdict` | string | `good` or `bad` |
| `count` | integer | Optional good-piece count; absent when unknown |
| `reason` | string | Optional reason code from the request table |
| `note` | string | Optional person's note |
| `pieces` | integer | Optional known total plate count; absent when unknown |
| `filament_preset` | string | Optional chosen filament preset; absent when unknown |

### Unjudged prints response fields

| Field | Type | Meaning |
|---|---|---|
| `prints` | array of history records | Matching resolved prints without any readable answer |
| `warning` | string | Optional results-file damage or capacity warning |

### Result show response fields

| Field | Type | Meaning |
|---|---|---|
| `history` | object | Matching history record, with its original printer outcome |
| `answers` | array of result answers | Every readable answer, oldest first; last one counts |
| `warning` | string | Optional results-file damage or capacity warning |

### Result quality summary fields

| Field | Type | Meaning |
|---|---|---|
| `total` | object | Quality counts across matching resolved prints |
| `printers` | object | Printer id to quality counts |
| `filament_presets` | object | Filament preset to quality counts; `Unknown` when unavailable |
| `files` | object | Saved file name to quality counts; `Unknown` when unavailable |
| `warning` | string | Optional results-file damage or capacity warning, or unavailable preparation details |

### Result quality counts fields

| Field | Type | Meaning |
|---|---|---|
| `answered` | integer | Prints with a readable answer; corrections count once |
| `unanswered` | integer | Resolved prints without an answer |
| `good_pieces` | integer | Sum of known good-piece counts from newest answers |
| `bad_pieces` | integer | Known plate count minus good count, when both are known |
| `unknown_piece_counts` | integer | Answered prints without both counts; totals are incomplete |
| `reasons` | object | Reason code to number of prints with that newest reason, not pieces |

### Result added to history reports

JSON history records optionally gain `result`, the newest result-answer object. Text
history appends its description; CSV appends a `result` column containing quoted answer
JSON only when at least one returned row has an answer (other rows have an empty cell).
Without any answers, text, JSON and CSV remain byte for byte unchanged. Stored
`history.jsonl` records never gain this field. The farm page reads the same JSON history
route and shows the result without adding any write control.

The journal and recovery limits are in [Judge finished parts](print.md#judge-finished-parts).
A corrupt or partial result line stops parsing there; prior readable answers remain
available with `warning`, and no later line is trusted. The next write preserves an
incomplete last line in a private `.damaged` backup before trimming it and continuing.
A corrupt complete line still refuses writes. Backups are capped at 32 MiB; inability
to preserve the tail leaves the journal untouched. Saves compact under each journal's
own lock using a private temporary file, sync and rename. Answers are kept while they
fit; only as needed, the oldest corrected answers go first, then the oldest answers
for executions no longer in history. The newest answer for each execution still in
history is never removed. If these alone fill the journal, a save returns 500 with
advice to back up results and reduce retained history. History is never rewritten.

Unwritable or damaged answer files return 500 on saves. Oversized/unreadable answer
files return 500 on result reads; history still returns its original records and logs
a warning only when it changes (a healthy read resets it). Unreadable, damaged, or
over-limit preparation metadata is optional: saves omit unknown piece counts and
filament presets, and summaries return a `warning` with unavailable presets grouped
as `Unknown`. Valid metadata already stored in an answer remains usable.

### Saved result preparation fields

These are private journal fields, not request or response fields. Unknown saved fields
are ignored. Compaction keeps the newest context for jobs still in history or prepared
within 90 days; legacy records without a time are kept only for jobs still in history.
The read cap is 50,000 lines. Writers can compact existing journals of up to 100,000
lines within the 32 MiB byte cap and 4096-byte line cap; if retained details still do
not fit, preparation leaves them unknown without blocking results.

| Field | Type | Meaning |
|---|---|---|
| `job_id` | string | Prepared job id |
| `prepared_at` | string | Optional UTC RFC 3339 preparation time; absent in older records |
| `pieces` | integer | Optional known total plate count |
| `filament_preset` | string | Optional chosen filament preset |

A quality summary reads up to 50,000 history records and 10,000 answers with byte and
line caps and no machine or history-write lock. It counts only retained resolved prints,
with no inferred success percentage. At most two result queries and two disk workers
run concurrently; a reader waits up to 200 ms at each permit before returning 409.
Preparation waits at most 500 ms for optional metadata. Stop, Cancel, history saves and
service startup never read the results journal or wait for its locks.
## Named access

HTTP Basic may select a configured `[[access]]` entry by its name. The legacy service
password remains unrestricted operate access. See [Who may do what](print.md#who-may-do-what).

| Route family | Minimum role |
|---|---|
| All GET routes, including HEAD | view |
| Job upload and preparation; queue add, remove, move | queue |
| Job Start; queue confirmations and dispatch; Pause, Resume, Clear; settings | operate |
| Job Cancel and printer Stop, including their confirmation requests | queue, or view with `view_may_stop` |
| General confirmations | The role of the requested action |
| Slicer compatibility routes | A printer's slicer key; Basic access does not replace it |

The exhaustive method/path policy lives in `src/access/policy.rs`; a test compares it with
the server's route declarations. Health GET remains public. Unknown future routes fail
closed for every login. Role refusals return HTTP 403; no challenge or machine action is issued.
They omit `sent`: a role check does not establish a job's earlier Start history. Printer restrictions apply to
lists and aggregate history before counting or pagination, and to job/preview/queue reads,
uploads, confirmations and mutations. An out-of-scope resource returns the same generic 404
as an absent resource. Limited logins cannot target `any` in the queue. Their queue reasons
are null to avoid disclosing other printers.

History accepts optional `who`, an access name of at most 64 ASCII letters, digits, dots,
underscores or hyphens. It selects records whose additive `who` array names that login.
Each array item has `name` and `action`; existing records can omit the array. The legacy
password is attributed to `legacy`. Local unauthenticated work has no named actor. Attribution
uses the existing history writer and is best effort. Invalid optional attribution is ignored.

Ten failed passwords in a rolling minute add one second to failed authentication replies
from that socket address. Correct credentials bypass the delay and reset that address's
counter, including Stop and Cancel. The address map is bounded to 4096 entries and does not
trust forwarding headers. A successful sign-in never waits for a failure delay.

### Combined route coverage and access

`docs/openapi.json` describes every declared method and implicit HEAD route. The combined
route test compares the real server declarations, role policy, and description in both
directions. New routes require explicit policy; a route without a rule answers 404
for every role and runs nothing.
All GET methods require read access. Feature mutations (care, spools, projects, results,
inspection, preparation and repeats) require queue access; Start and queue dispatch require
operate access. Stop and Cancel retain their separate role rule and view override.

Printer-limited logins receive 404 for aggregate reports or imports whose complete printer
scope is not supported yet: projects, results, statistics, metrics, care, spools, folder
reports, queue plans and history repeats. This includes every method on those paths.
These refusals do not reveal private records. Credentials are loaded at startup; later
credential-file damage does not block a previously allowed Stop or Cancel.

History records may carry `result`, `who`, `can_repeat`, `repeat_reason`, cost and statistics
metadata together. Their individual field tables above apply without replacing one
another. Access errors omit `sent`, because role checks do not establish prior attempt history.
Read-only scope errors also omit `sent`.

Backup includes all optional state described in the guide. Access policy is config data
and is included only with `--with-config`, with password material removed. External
project models and manifests remain outside the data-folder backup. Restore relocates
kept-file recipe paths and the data-folder path in project Start reviews, preserves
attempted flags and project links, and requires new bed checks and confirmations.
Doctor validates inbox records, result journals, preparation journals and access password
files read-only, in addition to the earlier optional stores.
