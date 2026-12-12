#!/usr/bin/env python3
"""Check that scheduled fuzzing covers every binary (Python 3.11+, PyYAML)."""

from pathlib import Path
import sys
import tomllib

import yaml

ROOT = Path(__file__).resolve().parent.parent


def check(manifest: dict, workflow: dict) -> None:
    expected = [entry["name"] for entry in manifest["bin"]]
    actual = workflow["jobs"]["fuzz"]["strategy"]["matrix"]["target"]
    if len(actual) != len(set(actual)) or set(actual) != set(expected):
        raise ValueError(
            "Fuzz matrix differs from fuzz/Cargo.toml; update matrix.target in "
            f".github/workflows/fuzz.yml. Expected {sorted(expected)}, got {actual}."
        )


def main() -> int:
    try:
        manifest = tomllib.loads((ROOT / "fuzz/Cargo.toml").read_text())
        workflow = yaml.load(
            (ROOT / ".github/workflows/fuzz.yml").read_text(), Loader=yaml.BaseLoader
        )
        check(manifest, workflow)
    except (ValueError, KeyError, TypeError, OSError, yaml.YAMLError) as error:
        print(error, file=sys.stderr)
        return 1
    print("Fuzz matrix matches every fuzz/Cargo.toml binary.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
