# Read-only printer checklist

Implemented `dutchman-print check <printer>` with two bounded status reads, state/detail stability, temperatures and elapsed time against the four-second budget. Only the selected configured printer gets clients. The separate command path calls telemetry and optional validated local preparation, never restoration, confirmation, upload or machine controls. Preparation reports estimate availability and removes its CLI input folder.

Added human and JSON output and exclusive-create `<printer>-<step>.json` status files. Saved reads contain normalized backend reports rather than vendor wire payloads, with private job ids, names and paths removed; backend report contracts exclude credentials.

Added mock-backed read-only checks for PrusaLink, OctoPrint, Moonraker, Snapmaker U1, Duet standalone/SBC, Repetier, Bambu, Elegoo SDCP, and Snapmaker HTTP/SACP. Added simulated saved-read/redaction and CLI preparation checks. Updated the guide, API scope note, hardware checklist pointers and changelog. README backend capabilities table is unchanged.

Checks passed: cargo fmt --all; cargo fmt --all -- --check; python3 scripts/changelog.py check; git diff --check.

Tests could not run here. The requested detached buildq print job was refused because the lane is not under ~/Documents/GitHub. The fallback dutchman job was refused because public code must use draft PR CI. Neither job was accepted or remains queued. No direct Cargo build/test was run, in accordance with lane rules.

Still required in CI: compile and run cargo test -p dutchman-print, and clippy. All new tests are unverified until CI runs them. Vendor raw wire capture is intentionally not exposed: the command saves each raw normalized backend status result before checklist aggregation, as documented.
