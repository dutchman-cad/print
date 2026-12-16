### Command line and install

- Refuse unknown fields in saved job, queue, safety, confirmation and history records instead of silently discarding them; identify confirmation storage read failures with recovery guidance.
- Preserve damaged pending history instead of falling back to legacy history and overwriting the file.
- docs/print.md and docs/print-api.md describe damaged-state recovery and the history journal exception.
