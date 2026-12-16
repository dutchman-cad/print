#!/usr/bin/env python3
"""Offline structural lock checks (Python 3.11+).

Cargo.lock has no feature list. FEATURE_EDGES records known feature-induced
requirements; Cargo --locked in CI remains the authoritative resolver check.
"""
from pathlib import Path
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
FEATURE_EDGES = {("time", "local-offset"): {"libc"}}


def dependency_tables(manifest):
    for key in ("dependencies", "dev-dependencies", "build-dependencies"):
        yield manifest.get(key, {})
    for target in manifest.get("target", {}).values():
        yield from dependency_tables(target)


def check_manifest(manifest, workspace, lock):
    errors = []
    packages = lock.get("package", [])
    owner = manifest["package"]["name"]
    parents = [p for p in packages if p["name"] == owner]
    if not parents:
        return [f"{owner} is missing from the lock file"]
    edges = {d.split()[0] for p in parents for d in p.get("dependencies", [])}
    names = {p["name"] for p in packages}
    for table in dependency_tables(manifest):
        for alias, value in table.items():
            spec = {"version": value} if isinstance(value, str) else value.copy()
            if spec.get("workspace"):
                inherited = workspace["workspace"]["dependencies"][alias]
                inherited = {"version": inherited} if isinstance(inherited, str) else inherited
                spec = {**inherited, **spec, "features": inherited.get("features", []) + spec.get("features", [])}
            name = spec.get("package", alias)
            if name not in names or name not in edges:
                errors.append(f"{owner} dependency {name} is missing from its locked dependency edges")
            for feature in spec.get("features", []):
                required = FEATURE_EDGES.get((name, feature), set())
                for package in (p for p in packages if p["name"] == name):
                    actual = {d.split()[0] for d in package.get("dependencies", [])}
                    for missing in sorted(required - actual):
                        errors.append(f"{name}/{feature} requires locked dependency {missing}")
    return errors


def check(root):
    errors = []
    workspace = tomllib.loads((root / "Cargo.toml").read_text())
    groups = [(root / "Cargo.lock", sorted(root.glob("crates/*/Cargo.toml"))),
              (root / "fuzz/Cargo.lock", [root / "fuzz/Cargo.toml", *sorted(root.glob("crates/*/Cargo.toml"))])]
    for lock_path, manifests in groups:
        if not lock_path.exists():
            errors.append(f"{lock_path.relative_to(root)}: missing; generate with Cargo and commit it")
            continue
        lock = tomllib.loads(lock_path.read_text())
        for path in manifests:
            manifest = tomllib.loads(path.read_text())
            for error in check_manifest(manifest, workspace, lock):
                errors.append(f"{path.relative_to(root)} ({lock_path.relative_to(root)}): {error}; regenerate the lock file with Cargo")
    return errors


def main():
    try:
        errors = check(ROOT)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"Cannot check lock files: {error}", file=sys.stderr)
        return 1
    for error in errors:
        print(error, file=sys.stderr)
    return bool(errors)


if __name__ == "__main__":
    sys.exit(main())
