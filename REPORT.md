# State mapping coverage

Implemented an advisory Ubuntu CI job (`continue-on-error: true`) installing
cargo-llvm-cov with taiki-e/install-action@cargo-llvm-cov and running
`cargo llvm-cov -p dutchman-print --summary-only`. Output, including failures,
is written to the job summary with pipeline failure preserved.

Inline Duet, PrusaLink, Repetier and Moonraker mappings were moved verbatim into
private helpers to permit direct unit tests. No mapping behavior was changed.
All new inputs are synthetic; no printer or external network host was contacted.

## States tested by backend

| Backend | New unit coverage |
| --- | --- |
| Duet (standalone and SBC share mapping) | Idle; processing, pausing, resuming, cancelling, changingTool -> printing; paused; busy, starting, updating, simulating -> busy; halted -> error; off/disconnected -> offline; unknown/missing -> error. |
| PrusaLink | IDLE, READY, FINISHED, STOPPED -> idle; printing, busy, paused, attention; unknown/error/empty -> error. |
| Repetier-Server | Deactivated/offline; idle; named active job -> printing; empty/non-string job, invalid online, inactive and missing fields -> error. |
| Moonraker | Startup -> busy; disconnected -> offline; unknown/shutdown -> error; ready standby/complete/cancelled -> idle, printing -> printing, paused -> paused, with all true/false/missing activity combinations and unknown/missing states. |
| OctoPrint (also Snapmaker U1) | Idle, printing, paused, busy, offline, error; every text alias, each activity flag, missing flags, readiness failure and transition text. |
| Bambu | IDLE/FINISH/FAILED -> idle; PREPARE/RUNNING -> printing; PAUSE -> paused; unknown -> error; active error and serious HMS -> error; paused HMS -> attention; disconnected/stale/unanswered -> offline. |
| Elegoo SDCP resin | Every substate 0–10 crossed with every activity 0–4: idle, printing, paused, busy, error; invalid/missing activity and substate; each known error code and unknown error. |
| Elegoo SDCP Centauri | Every recognized code -> idle/printing/paused; unknown/missing -> error. |
| Snapmaker HTTP | IDLE -> idle or attention with non-printing head; unknown string, numeric, blank, absent -> error. |
| Snapmaker SACP | Printing modules 0/13 -> busy; absent or non-printing/unknown modules -> attention. |

## Checks

- `cargo fmt --all` and `cargo fmt --all -- --check`: passed.
- `python3 scripts/changelog.py check`: passed.
- `git diff --check`: passed.
- Requested detached crate test job with project `print`: refused because the
  worktree was not accepted under that project's configured root.
- Retried with project `dutchman`: refused by buildq's public-code CI policy.
- Requested local llvm-cov run through project `dutchman`: refused by the same policy.
- No buildq job was accepted or remains running. Following the brief, stopped testing.

Pending: GitHub CI must compile and execute the new tests, run Clippy, and produce
the first coverage measurement. No local coverage percentage is available.
Documentation and one changelog fragment are included. Draft publication is handled
by the lane runner; files are left unstaged.
