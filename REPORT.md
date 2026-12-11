# Never-crash lint enforcement

Done: added explicit crate-level denial of `unwrap_used`, `expect_used`, `panic`,
`indexing_slicing`, and `unreachable` in both library and CLI entry points.
The existing workspace lint table remains inherited. Test builds have a
`cfg_attr(test, allow(...))` exception for these five lints; integration tests
continue to use their existing test-only allowances and clippy.toml settings.
Production library code compiled for integration tests retains the denials.
No non-test allowances were added.

No production panic calls were identified in the source review. No runtime
behavior or user-visible messages changed, so no malformed-reply tests, guide
or API changes, or changelog fragment were needed. No tests were added.

Checks passed:
- `cargo fmt --all` and `cargo fmt --all -- --check`.
- `git diff --check`.
- `python3 scripts/changelog.py check`.

Blocked validation:
- `cargo clippy -p dutchman-print --all-targets -- -D warnings` through buildq.
- `cargo test -p dutchman-print` through buildq.

Both commands were attempted with `buildq run --detach print` and retried with
project `dutchman`. The print route rejected this worktree path; the dutchman
route refused public-code jobs and required draft PR GitHub CI. Neither route
created a job, so there was no job ID to wait on. Testing stopped after these
refusals. CI Clippy and tests still need to pass; green CI is not yet verified.
