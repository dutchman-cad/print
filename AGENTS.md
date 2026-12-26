# Contributing instructions

Dutchman Print is a local printer companion for SolidCraft and a standalone command line.
It is Rust, Apache-2.0. It prepares and sends jobs through an open job API, using separately
installed slicers.

## Who decides

[@raykholo](https://github.com/raykholo) is the maintainer and owns this repository. Treat a review, a request, or an
answer from that account as the project's decision, not as one opinion among several. GitHub labels those comments
"Member", because it has no label for maintainers and gives owners the same one as everybody else in the organization.
Details: [MAINTAINERS.md](MAINTAINERS.md).

## Read first

- [docs/print.md](docs/print.md): configuration, commands, slicers, and backends.
- [docs/print-api.md](docs/print-api.md): job API v1, reports, and machine confirmation.

## Layout

| Path | What is there |
|---|---|
| `crates/dutchman-print/src` | Printer backends, configuration, slicing, uploads, job API, and command line. |
| `crates/dutchman-print/tests` | Synthetic inputs, simulated protocol servers, and command line tests. |
| `docs/` | Companion guide and job API specification. |
| `changelog.d/` | Unreleased changes; one fragment per change. |
| `scripts/changelog.py` | Changelog validation and assembly. |
| `scripts/license-notices.py` | License texts of the crates in a release, and which licenses are allowed. |
| `scripts/package-managers.py` | Homebrew, winget, Scoop, and Arch packages for a published release. |
| `scripts/ci-scope.py` | Which CI jobs a pull request needs. |
| `scripts/require-green-main.py` | Stops a release whose commit is not green on main. |

Shared HTTP and storage guards come from `dutchman-serve`, pinned to a Git revision in
`crates/dutchman-print/Cargo.toml`.

## Checks

Run what CI runs (`.github/workflows/ci.yml`):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/changelog.py check
```

CI also checks Rust 1.89. macOS and Windows tests, coverage, fuzz checks, and binaries run on
main, and on a pull request that changes platform code, Cargo files, or the CI workflow. To run
them on another pull request, add the `full-ci` label, then push or rerun CI. A release needs
every job green on main. Keep filesystem and path
handling portable. On the shared build machine, run Cargo through `buildq run dutchman`
with this checkout as the worktree; set Cargo's `env.TMPDIR` to a private folder below home.

## Rules

- **Never crash.** No `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`,
  or slice indexing outside tests; no `unsafe`. Hostile input comes back as an error.
  Cap sizes, counts, subprocess output, and time spent processing untrusted input.
- **Stable reports.** Only add fields within an API schema version. Document changes in
  `docs/print-api.md`; keep command line and API behavior consistent.
- **Messages.** Plain, specific, sentence case; say what to do next. Never expose credentials,
  confirmation values, or private backend addresses in errors or logs.
- **Machine actions.** Preserve fresh confirmation, bed-clear acknowledgement, readiness,
  and reconciliation checks. Never retry an uncertain start automatically.
- **Docs move with the code.** Update the guide, API specification, and a changelog fragment
  when changing commands, fields, configuration, or behavior.

## Clean-room rule

- Protocol facts come only from vendors' public documentation. Community protocol
  documentation may supply facts only.
- Never read or copy printer server, printer client, or slicer source code. Never use leaked,
  confidential, or decompiled material.
- Run slicers only as external programs through their public command lines; never include
  or link their implementation code.
- Tests use synthetic inputs and simulated printers on `127.0.0.1` only. Never contact real
  printers. Keep optional local slicer checks separate from the default test suite.
- Never upload design files or credentials while investigating a problem.

## Fuzzing

Run `scripts/fuzz-run.sh <target|all> <seconds-per-target>`. It needs a nightly
toolchain and cargo-fuzz, and never connects to printers.
See fuzz/README.md for coverage and synthetic seeds. Logs go in fuzz/logs;
crash inputs go in fuzz/artifacts/<target>. Reproduce and minimize crashes before
adding a crate regression test.
