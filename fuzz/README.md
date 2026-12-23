# Printer response fuzzing

Twenty-nine independent cargo-fuzz targets call only in-memory code. Seeds are synthetic
JSON, TOML, Digest headers, G-code comments, FTP text and binary bytes in the shapes used by crate tests.
No target constructs a client, opens a file, runs a slicer or connects to a printer.
New archive targets use at most 128 entries and 64 KiB of input; slicer archive
expansion shares a 64 KiB budget. Upload extraction guards supplied by
`dutchman-serve` remain outside this crate’s in-memory target.

Run from the repository root with an existing nightly and cargo-fuzz:

```sh
scripts/fuzz-run.sh all 60
scripts/fuzz-run.sh sacp 300
```

The separate workspace leaves normal builds unchanged. The runner builds all targets,
runs each selected target with a 2 GiB RSS cap and ten-second per-input timeout, and
writes logs under fuzz/logs and failures under fuzz/artifacts/<target>.
A nonzero target exit makes the runner fail.
Summary crash counts include retained artifacts from earlier runs.

## Scheduled runs and results

The GitHub Actions **Fuzz** workflow runs all twenty-nine targets every Sunday at
06:00 UTC on the default branch. To run it manually, open **Actions → Fuzz →
Run workflow**, choose a branch and optionally set `seconds` (default 300 per
target; integer from 1 to 3600). Each target has its own Ubuntu job, nightly Rust,
a cached cargo-fuzz installation and a 2 GiB RSS limit. Jobs have a 90-minute
limit including installation and compilation; one failure does not cancel others.

Open the run and select a target job to read its output. A failed target uploads
any inputs in `fuzz/artifacts/<target>/` as `fuzz-<target>` on the run summary,
retained for 14 days. Setup failures or job timeouts may have no crash artifact;
read the failing step's log. Download and extract an artifact, then reproduce
and minimize the input before adding a synthetic regression test:

```sh
cd fuzz
cargo +nightly fuzz run sacp /path/to/crash-input
cargo +nightly fuzz tmin sacp /path/to/crash-input
```

Replace `sacp` with the failed target. These targets never contact printers.
When adding or removing a `[[bin]]` in `fuzz/Cargo.toml`, update the explicit
matrix in `.github/workflows/fuzz.yml`. CI checks agreement with
`python3 scripts/check-fuzz-matrix.py` (Python 3.11+ and PyYAML required).

## Target coverage

| Target | Pure entry points |
|---|---|
| prusalink | parse_state |
| duet | parse_state |
| prusalink_digest | digest (MD5, MD5-sess, qop and quoted challenge fields) |
| duet_login | login_reply (standalone and SBC session keys, errors and timeout bounds) |
| sdcp_envelope | receive (status routing, board matching, response envelope and Ack), ack_meaning |
| repetier | Client::checked, entries |
| octoprint | file_identity, history, history_date, summary |
| moonraker | result, monitor::baseline, merge, eventtime |
| moonraker_monitor | monitor::baseline, merge, eventtime (dedicated target) |
| proxy | CONNECT reply status, proxy URL and percent-encoded credentials |
| server_headers | confirmation header multiplicity and values, confirmation JSON |
| confirmation | persisted confirmation ledger and intent JSON |
| upload_3mf | 3MF archive entry names, model-part selection and entry limit |
| upload_stl | upload::stl::check (binary length and numbers, text lines) |
| slicer_archive | bounded archive decompression and embedded G-code metadata |
| upload_bgcode | binary G-code blocks, checksums, decompression and MeatPack |
| bambu | Telemetry::report (newline-separated sequences) |
| ftps | parse_reply_line, passive_port |
| slicer | output::parse, numbers, time, thumbnail; thumbnail::fuzz (PNG and QOI pictures); printer_model, plate_number; upload::gcode::check |
| config | Config::from_text and validation |
| sacp | Decoder::push/next_packet, parse_modules, parse_machine, Reader |
| snapmaker_http | Machine::from_connect, status |
| sdcp | report, resin, centauri, layers, temperature |
| queue | saved queue parser |
| safety | safety snapshot parser, including stop_required |
| history_pending | pending history and legacy safety metadata parsers |
| history | JSONL history parser |
| stop_receipt | receipt decoding, timestamp and file identity matching |
| error_reply | HTTP backend error normalization, CLI backend conversion and queue error documents; JSON validity, 64 KiB cap and NotSent marker |
| confirmations | ledger decoding and restart invalidation, including saturated expiry arithmetic |

## Parser inventory

The following inventory includes response-consuming network methods and their pure
helpers. Network orchestration is listed for auditability, not executed by fuzzing.
HTTP JSON decoding uses serde_json; targets exercise the protocol helpers after decoding.
Progress is stream accounting and timeouts, not a response parser. printers_duet and
printers_repetier reconcile already parsed snapshots; they have no separate wire decoder.

Coverage limits: FTPS I/O line bounds, HTTP snapshot composition and network monitor
event routing remain in I/O methods and are not directly covered by these targets.
Repetier-Server uses API-key authentication rather than session login; the existing
repetier target reaches its checked reply parser. Protocol targets cap inputs at 64 KiB; error_reply permits up to 1 MiB to exercise oversized messages.
The SDCP envelope target uses local channels without starting a worker; command
correlation and machine actions remain outside its scope.

| File | Functions (including response consumers and validation) |
|---|---|
| prusalink.rs | `prusalink.rs:drop`, `prusalink.rs:refused`, `prusalink.rs:validate`, `prusalink.rs:storage_name`, `prusalink.rs:read_only`, `prusalink.rs:shutdown`, `prusalink.rs:new`, `prusalink.rs:raw`, `prusalink.rs:raw_once`, `prusalink.rs:request`, `prusalink.rs:nozzle_diameter`, `prusalink.rs:storage`, `prusalink.rs:json`, `prusalink.rs:terminal`, `prusalink.rs:snapshot`, `prusalink.rs:snapshot_in`, `prusalink.rs:offline`, `prusalink.rs:md5`, `prusalink.rs:quoted`, `prusalink.rs:digest` |
| moonraker.rs | `moonraker.rs:controls`, `moonraker.rs:refuse`, `moonraker.rs:validate`, `moonraker.rs:new`, `moonraker.rs:request`, `moonraker.rs:drop`, `moonraker.rs:json`, `moonraker.rs:command`, `moonraker.rs:upload`, `moonraker.rs:acknowledge`, `moonraker.rs:delete`, `moonraker.rs:metadata`, `moonraker.rs:shutdown`, `moonraker.rs:snapshot`, `moonraker.rs:snapshot_in`, `moonraker.rs:status_objects`, `moonraker.rs:review`, `moonraker.rs:offline`, `moonraker.rs:tools`, `moonraker.rs:check_tools`, `moonraker.rs:result`, `moonraker.rs:safe_filename`, `moonraker.rs:encode`, `moonraker.rs:ready`, `moonraker.rs:fuzz_parse` |
| moonraker_monitor.rs | `moonraker_monitor.rs:cached`, `moonraker_monitor.rs:drop`, `moonraker_monitor.rs:new`, `moonraker_monitor.rs:shutdown`, `moonraker_monitor.rs:check`, `moonraker_monitor.rs:read`, `moonraker_monitor.rs:merge`, `moonraker_monitor.rs:baseline`, `moonraker_monitor.rs:eventtime`, `moonraker_monitor.rs:connect`, `moonraker_monitor.rs:run` |
| octoprint.rs | `octoprint.rs:refuse`, `octoprint.rs:validate`, `octoprint.rs:new`, `octoprint.rs:request`, `octoprint.rs:drop`, `octoprint.rs:json`, `octoprint.rs:command`, `octoprint.rs:upload`, `octoprint.rs:acknowledge`, `octoprint.rs:delete`, `octoprint.rs:observe`, `octoprint.rs:snapshot`, `octoprint.rs:snapshot_in`, `octoprint.rs:offline`, `octoprint.rs:review`, `octoprint.rs:file_identity`, `octoprint.rs:ready`, `octoprint.rs:history`, `octoprint.rs:state_text`, `octoprint.rs:connecting`, `octoprint.rs:summary`, `octoprint.rs:history_date`, `octoprint.rs:fuzz_parse` |
| duet.rs | `duet.rs:refuse`, `duet.rs:validate`, `duet.rs:encode`, `duet.rs:safe_filename`, `duet.rs:staged_path`, `duet.rs:crc32`, `duet.rs:text`, `duet.rs:shutdown`, `duet.rs:new`, `duet.rs:raw`, `duet.rs:drop`, `duet.rs:login`, `duet.rs:expire`, `duet.rs:touch`, `duet.rs:call`, `duet.rs:json`, `duet.rs:model`, `duet.rs:models`, `duet.rs:gcode`, `duet.rs:stored`, `duet.rs:upload`, `duet.rs:delete`, `duet.rs:acknowledge`, `duet.rs:snapshot`, `duet.rs:snapshot_in`, `duet.rs:review`, `duet.rs:offline`, `duet.rs:ready`, `duet.rs:drop` |
| printers_duet.rs | `printers_duet.rs:reconcile_duet`, `printers_duet.rs:duet_send`, `printers_duet.rs:duet_control`, `printers_duet.rs:wait_duet`, `printers_duet.rs:start_duet`, `printers_duet.rs:stop_duet` |
| repetier.rs | `repetier.rs:controls`, `repetier.rs:refuse`, `repetier.rs:validate`, `repetier.rs:encode`, `repetier.rs:text`, `repetier.rs:shown`, `repetier.rs:stem`, `repetier.rs:named`, `repetier.rs:entries`, `repetier.rs:new`, `repetier.rs:request`, `repetier.rs:drop`, `repetier.rs:checked`, `repetier.rs:command`, `repetier.rs:models`, `repetier.rs:jobs`, `repetier.rs:can_upload`, `repetier.rs:upload`, `repetier.rs:delete`, `repetier.rs:acknowledge`, `repetier.rs:snapshot`, `repetier.rs:snapshot_in`, `repetier.rs:review`, `repetier.rs:offline`, `repetier.rs:ready` |
| printers_repetier.rs | `printers_repetier.rs:reconcile_repetier`, `printers_repetier.rs:repetier_control`, `printers_repetier.rs:wait_repetier`, `printers_repetier.rs:start_repetier`, `printers_repetier.rs:review_repetier` |
| bambu.rs | `bambu.rs:unsupported`, `bambu.rs:controls`, `bambu.rs:validate`, `bambu.rs:validate_enrollment`, `bambu.rs:verify_server_cert`, `bambu.rs:verify_tls12_signature`, `bambu.rs:verify_tls13_signature`, `bambu.rs:supported_verify_schemes`, `bambu.rs:tls`, `bambu.rs:default`, `bambu.rs:value_id`, `bambu.rs:material`, `bambu.rs:active_error`, `bambu.rs:serious_hms`, `bambu.rs:hms_detail`, `bambu.rs:report`, `bambu.rs:printer`, `bambu.rs:drop`, `bambu.rs:shutdown`, `bambu.rs:delete`, `bambu.rs:upload`, `bambu.rs:check_materials`, `bambu.rs:check_control`, `bambu.rs:ready`, `bambu.rs:command`, `bambu.rs:new`, `bambu.rs:snapshot`, `bambu.rs:acknowledge`, `bambu.rs:monitor`, `bambu.rs:fingerprint` |
| bambu_ftps.rs | `bambu_ftps.rs:refused`, `bambu_ftps.rs:reply`, `bambu_ftps.rs:command`, `bambu_ftps.rs:accepted`, `bambu_ftps.rs:passive_port`, `bambu_ftps.rs:upload`, `bambu_ftps.rs:upload_with_idle`, `bambu_ftps.rs:delete` |
| elegoo_sdcp.rs | `elegoo_sdcp.rs:parse`, `elegoo_sdcp.rs:default`, `elegoo_sdcp.rs:controls`, `elegoo_sdcp.rs:validate`, `elegoo_sdcp.rs:url`, `elegoo_sdcp.rs:text`, `elegoo_sdcp.rs:temperature`, `elegoo_sdcp.rs:layers`, `elegoo_sdcp.rs:resin_substate`, `elegoo_sdcp.rs:resin_error`, `elegoo_sdcp.rs:ack_meaning`, `elegoo_sdcp.rs:resin`, `elegoo_sdcp.rs:centauri`, `elegoo_sdcp.rs:report`, `elegoo_sdcp.rs:drop`, `elegoo_sdcp.rs:now`, `elegoo_sdcp.rs:refuse`, `elegoo_sdcp.rs:envelope`, `elegoo_sdcp.rs:shutdown`, `elegoo_sdcp.rs:new`, `elegoo_sdcp.rs:with_timing`, `elegoo_sdcp.rs:profile`, `elegoo_sdcp.rs:begin`, `elegoo_sdcp.rs:live`, `elegoo_sdcp.rs:printer`, `elegoo_sdcp.rs:offline`, `elegoo_sdcp.rs:snapshot`, `elegoo_sdcp.rs:acknowledge`, `elegoo_sdcp.rs:check_control`, `elegoo_sdcp.rs:refusal`, `elegoo_sdcp.rs:stop`, `elegoo_sdcp.rs:command`, `elegoo_sdcp.rs:run`, `elegoo_sdcp.rs:serve`, `elegoo_sdcp.rs:receive` |
| snapmaker_http.rs | `snapmaker_http.rs:default`, `snapmaker_http.rs:from_connect`, `snapmaker_http.rs:status`, `snapmaker_http.rs:usable_token`, `snapmaker_http.rs:drop`, `snapmaker_http.rs:shutdown`, `snapmaker_http.rs:new`, `snapmaker_http.rs:with_timing`, `snapmaker_http.rs:begin`, `snapmaker_http.rs:live`, `snapmaker_http.rs:printer`, `snapmaker_http.rs:snapshot`, `snapmaker_http.rs:request`, `snapmaker_http.rs:drop`, `snapmaker_http.rs:disconnect`, `snapmaker_http.rs:run`, `snapmaker_http.rs:connection` |
| snapmaker_sacp.rs | `snapmaker_sacp.rs:crc8`, `snapmaker_sacp.rs:checksum`, `snapmaker_sacp.rs:request`, `snapmaker_sacp.rs:encode`, `snapmaker_sacp.rs:push`, `snapmaker_sacp.rs:rejected`, `snapmaker_sacp.rs:buffered`, `snapmaker_sacp.rs:discard`, `snapmaker_sacp.rs:next_packet`, `snapmaker_sacp.rs:take`, `snapmaker_sacp.rs:u8`, `snapmaker_sacp.rs:u16`, `snapmaker_sacp.rs:u32`, `snapmaker_sacp.rs:string`, `snapmaker_sacp.rs:done`, `snapmaker_sacp.rs:module`, `snapmaker_sacp.rs:parse_modules`, `snapmaker_sacp.rs:parse_machine`, `snapmaker_sacp.rs:machine_name`, `snapmaker_sacp.rs:module_name`, `snapmaker_sacp.rs:printing_module`, `snapmaker_sacp.rs:status`, `snapmaker_sacp.rs:default`, `snapmaker_sacp.rs:drop`, `snapmaker_sacp.rs:shutdown`, `snapmaker_sacp.rs:new`, `snapmaker_sacp.rs:with_timing`, `snapmaker_sacp.rs:begin`, `snapmaker_sacp.rs:live`, `snapmaker_sacp.rs:printer`, `snapmaker_sacp.rs:snapshot`, `snapmaker_sacp.rs:run`, `snapmaker_sacp.rs:serve`, `snapmaker_sacp.rs:apply` |
| progress.rs | `progress.rs:channel`, `progress.rs:touch`, `progress.rs:new`, `progress.rs:poll_read`, `progress.rs:poll_write`, `progress.rs:poll_flush`, `progress.rs:poll_shutdown`, `progress.rs:timeout` |
| config.rs | `config.rs:has_scenario`, `config.rs:validate_scenario`, `config.rs:load`, `config.rs:load_for_fingerprint`, `config.rs:load_mode`, `config.rs:from_text`, `config.rs:validate`, `config.rs:validate_mode`, `config.rs:slicer_for`, `config.rs:sliceless`, `config.rs:default_path`, `config.rs:unknown_kind` |
| slicer/output.rs | `slicer/output.rs:finish`, `slicer/output.rs:io_error`, `slicer/output.rs:zip_error`, `slicer/output.rs:open_zip`, `slicer/output.rs:copy_bounded`, `slicer/output.rs:png_file`, `slicer/output.rs:comment_regions`, `slicer/output.rs:parse`, `slicer/output.rs:numbers`, `slicer/output.rs:time`, `slicer/output.rs:thumbnail`, `slicer/output.rs:printer_model`, `slicer/output.rs:plate_number` |
| upload/gcode.rs | `upload/gcode.rs:check` |

The `queue`, `safety`, `history_pending` and `history` targets exercise bounded state-file parsers, including legacy pending metadata in safety snapshots. History preserves recovery of an incomplete final JSONL line.
The history retry queue contains in-memory tasks only; its saved audit metadata is
covered by history_pending. Receipt and confirmation targets use the production
readers with a 16 MiB input cap, deterministic times and no filesystem access.
Unknown saved fields remain accepted. Confirmation capacity checks and the
Stop/Cancel fallback are orchestration outside these pure targets.
