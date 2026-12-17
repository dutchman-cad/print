#!/usr/bin/env python3
"""Decide whether a CI run needs every job. Prints `full=`, `fuzz=` and `systems=` lines.

Everything runs on main. A pull request runs everything when it carries the full-ci label or
changes code that depends on the operating system. When that cannot be read, everything runs.
"""

import json
import os
import re
import subprocess

# Read against the diff with whole functions as context, so a change inside a Windows-only
# function counts although the changed line itself does not name Windows.
PLATFORM = re.compile(
    r"cfg(_attr)?!?\s*\(.*\b(windows|unix|macos|linux|target_os|target_family|target_arch)\b"
    r"|std::os::|std::env::consts|\.exe\b|PermissionsExt|from_mode\("
)
FILES = re.compile(
    r"^(?!fuzz/)(.*/)?(Cargo\.toml|Cargo\.lock|build\.rs)$|^\.cargo/|^\.github/workflows/(ci|release)\.yml$"
    r"|^scripts/(ci-scope|require-green-main)\.py$"
)


def platform_change(files: list[str], diff: str) -> bool:
    """Whether the change touches the build, the CI itself, or platform-specific code."""
    if any(FILES.search(name) for name in files):
        return True
    return any(PLATFORM.search(line) for line in diff.splitlines() if line[:1] in "+- ")


def out(*command: str) -> str:
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def scope() -> tuple[bool, bool]:
    """(run everything, run the fuzz check)"""
    if os.environ.get("GITHUB_EVENT_NAME") != "pull_request":
        return True, True
    try:
        # Read now, not from the event, so a rerun sees a label added after the push.
        issue = f"repos/{os.environ['GITHUB_REPOSITORY']}/issues/{os.environ['PR']}/labels"
        if "full-ci" in out("gh", "api", issue, "--jq", ".[].name").splitlines():
            return True, True
        # HEAD is the pull request merged into its base, so only its own changes count.
        since = "HEAD^1...HEAD"
        files = out("git", "diff", "--name-only", since).splitlines()
        diff = out("git", "diff", "--function-context", since, "--", "*.rs")
        everything = platform_change(files, diff)
        # The fuzz targets call the crate's fuzz_* functions, so a change there can break them.
        fuzz = "fuzz_" in diff or any("fuzz" in name for name in files)
        return everything, everything or fuzz
    except (KeyError, OSError, subprocess.CalledProcessError):
        return True, True


def main() -> None:
    everything, fuzz = scope()
    systems = ["ubuntu-latest"] + (["macos-latest", "windows-latest"] if everything else [])
    print(f"full={str(everything).lower()}")
    print(f"fuzz={str(fuzz).lower()}")
    print(f"systems={json.dumps(systems)}")


if __name__ == "__main__":
    main()
