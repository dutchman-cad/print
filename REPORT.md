# Cura slicer report

- Done: add kind cura with definition and ordered settings paths, existing-file validation, a 32-file limit, PATH discovery, and separate argument values.
- Done: reuse private job working directory, subprocess timeout/cancellation, bounded diagnostics, fresh output handling, and bounded G-code inspection.
- Done: parse Cura TIME and filament metres into existing estimate fields; ignore FLAVOR metadata and reject malformed/nonfinite/overflowing estimates.
- Done: add exact-argument fake-engine preparation through the simulated job backend, configuration-error tests, and parser tests. No installed Cura or real printer is used.
- Done: update docs/print.md, docs/print-api.md, and changelog.d/cura.md.
- Limitation: direct model loading depends on the installed engine. Builds without 3MF input support need a user-installed wrapper that converts the submitted 3MF before running CuraEngine. Native conversion is not implemented or tested.
- Checks passed: cargo fmt --all; cargo fmt --all -- --check; python3 scripts/changelog.py check; git diff --check.
- Tests blocked: buildq print refused the worktree location; buildq dutchman refused public-code work under CI policy. No job started. Per instructions, stopped testing after these refusals.
- Still required: CI compilation, Rust tests, clippy, platform and MSRV checks. No real Cura validation was performed.
