#!/usr/bin/env python3
"""Write the license texts of the crates and the Rust standard library inside a Print binary."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = "dutchman-print"
FILENAME = "THIRD-PARTY-NOTICES.txt"
# The standard library is linked in too, but cargo metadata does not list it. Its texts come from
# the toolchain that built the binary, unchanged.
RUST_FILENAME = "RUST-LIBRARY-NOTICES.html"
# Licenses whose terms the archive meets by carrying their text. Review a new one before adding it.
ALLOWED = {"Apache-2.0", "BSD-3-Clause", "ISC", "MIT", "Unicode-3.0", "Zlib"}
# Reviewed crates published without a license text, by exact version so an update is reviewed again.
# Print's own LICENSE is the unmodified Apache License 2.0, so it supplies that text.
NO_TEXT = {
    ("asn1-rs-impl", "0.2.0"): "Published without a license file. Its license is MIT or Apache-2.0; "
                               "Print uses it under Apache-2.0.",
    ("rumqttc", "0.25.1"): "Published without a license file. Its license is Apache-2.0.",
}
FORBIDDEN = re.compile(r"(?:^|[^a-z])[al]?gpl", re.IGNORECASE)
WORD = re.compile(r"(?:^|[^a-z])(?:un)?licen[cs]es?(?:$|[^a-z])|^copying", re.IGNORECASE)
NOTICE = re.compile(r"^(?:notice|copyright|third.?party)", re.IGNORECASE)
NOT_TEXT = {".c", ".cc", ".go", ".h", ".js", ".json", ".pl", ".py", ".rs", ".sh", ".toml", ".yaml", ".yml"}
RULE = "=" * 80


def allowed(expression: str) -> bool:
    """Whether an SPDX expression can be met with allowed licenses; Cargo's old "/" means OR."""
    tokens = re.findall(r"[()/]|[^\s()/]+", expression)

    def take() -> str:
        if not tokens:
            raise ValueError("ends early")
        return tokens.pop(0)

    def term() -> bool:
        name = take()
        if name == "(":
            result = either()
            if take() != ")":
                raise ValueError("has an unclosed parenthesis")
            return result
        if name in (")", "/", "AND", "OR", "WITH"):
            raise ValueError(f"has an unexpected {name}")
        if tokens and tokens[0] == "WITH":
            take()
            name += " WITH " + take()
        return name in ALLOWED

    def both() -> bool:
        result = term()
        while tokens and tokens[0] == "AND":
            take()
            result = term() and result
        return result

    def either() -> bool:
        result = both()
        while tokens and tokens[0] in ("OR", "/"):
            take()
            result = both() or result
        return result

    result = either()
    if tokens:
        raise ValueError(f"has an unexpected {tokens[0]}")
    return result


def linked(metadata: dict) -> list[dict]:
    """Crates reached from the program through normal dependencies, without the program itself."""
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in (metadata.get("resolve") or {}).get("nodes", [])}
    roots = [key for key in metadata["workspace_members"] if packages[key]["name"] == PROGRAM]
    if len(roots) != 1:
        raise ValueError(f"The Cargo metadata does not have one {PROGRAM} package.")
    seen, waiting = set(roots), roots[:]
    while waiting:
        for item in nodes[waiting.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in item["dep_kinds"])
            if normal and item["pkg"] not in seen:
                seen.add(item["pkg"])
                waiting.append(item["pkg"])
    found = [packages[key] for key in seen - set(roots)]
    return sorted(found, key=lambda item: (item["name"], item["version"], item["id"]))


def text_of(path: Path) -> str:
    data = path.read_bytes()
    try:
        text = data.decode("utf-8-sig")
    except UnicodeDecodeError:
        text = data.decode("latin-1")
    # Line endings and trailing spaces do not make another license.
    return "\n".join(line.rstrip() for line in text.splitlines()).strip("\n")


def texts(package: dict) -> tuple[list[tuple[str, str]], bool]:
    """Each license and notice file as (path, text), and whether one is the crate's own license."""
    folder = Path(package["manifest_path"]).parent
    found, own = {}, False
    named = folder / package["license_file"] if package.get("license_file") else None
    for path in sorted(folder.rglob("*")):
        inside = path.relative_to(folder)
        # A LICENSES folder holds files named after the license, such as MIT.txt.
        in_folder = any(re.fullmatch(r"licen[cs]es?", part, re.IGNORECASE) for part in inside.parts[:-1])
        license_file = path == named or in_folder or WORD.search(path.name)
        if (license_file or NOTICE.search(path.name)) and path.suffix.lower() not in NOT_TEXT \
                and path.is_file():
            found[inside.as_posix()] = text_of(path)
            # Texts deeper in the crate cover code it carries from elsewhere, not the crate.
            top = len(inside.parts) == 1 or (in_folder and len(inside.parts) == 2)
            own = own or bool(license_file and found[inside.as_posix()] and (top or path == named))
    # A crate from a Git repository or this one usually keeps its license at the repository root.
    if not (package.get("source") or "").startswith(("registry+", "sparse+")):
        while not (folder / ".git").exists() and folder.parent != folder:
            folder = folder.parent
            for path in sorted(folder.iterdir()):
                license_file = WORD.search(path.name)
                if (license_file or NOTICE.search(path.name)) and path.suffix.lower() not in NOT_TEXT \
                        and path.is_file():
                    text = text_of(path)
                    found[f"{path.name} (repository)"] = text
                    own = own or bool(license_file and text)
    return [(name, text) for name, text in found.items() if text], own


def notices(metadata: dict, target: str) -> str:
    """The whole file, or an error naming every crate that needs a decision."""
    forbidden, problems, entries, numbers = [], [], [], {}
    for package in linked(metadata):
        label = f"{package['name']} {package['version']}"
        expression = package.get("license")
        if not expression:
            problems.append(f"{label}: has no license expression.")
            continue
        if FORBIDDEN.search(expression):
            forbidden.append(f"{label}: {expression}: GPL, LGPL and AGPL are never allowed.")
            continue
        try:
            if not allowed(expression):
                problems.append(f"{label}: {expression}: is not on the allowed license list.")
                continue
        except ValueError as error:
            problems.append(f"{label}: {expression}: the license expression {error}.")
            continue
        found, own = texts(package)
        reason = None
        if not own:
            reason = NO_TEXT.get((package["name"], package["version"]))
            if reason is None:
                problems.append(f"{label}: {expression}: has no license text in its folder.")
                continue
            found.append(("Apache License 2.0", text_of(Path(metadata["workspace_root"]) / "LICENSE")))
        entry = [label, f"  License: {expression}",
                 f"  Repository: {package.get('repository') or 'not stated'}"]
        if reason:
            entry.append(f"  Note: {reason}")
        entry += [f"  Text {numbers.setdefault(text, len(numbers) + 1)}: {name}" for name, text in found]
        entries.append("\n".join(entry))
    if forbidden or problems:
        raise ValueError("\n".join(["These crates cannot be shipped as they are:", *forbidden, *problems]))
    parts = [f"Third-party notices for Dutchman Print, {target}\n\n"
             "This program contains the crates below. Each lists its license, its source\n"
             "repository, and the numbers of its license and notice texts, which follow the\n"
             "list. Identical texts appear once. The Rust standard library's notices are in\n"
             f"{RUST_FILENAME}.", *entries]
    parts += [f"{RULE}\nText {number}\n{RULE}\n\n{text}" for text, number in numbers.items()]
    return "\n\n".join(parts) + "\n"


def cargo_metadata(target: str) -> dict:
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE)
    if result.returncode:
        raise ValueError("cargo metadata failed; its message is above.")
    return json.loads(result.stdout)


def rust_notices(sysroot: Path | None = None) -> bytes:
    """The standard library's copyright page, as the Rust toolchain ships it."""
    if sysroot is None:
        result = subprocess.run(["rustc", "--print", "sysroot"], cwd=ROOT, stdout=subprocess.PIPE, text=True)
        if result.returncode:
            raise ValueError("rustc --print sysroot failed; its message is above.")
        sysroot = Path(result.stdout.strip())
    path = sysroot / "share/doc/rust/COPYRIGHT-library.html"
    data = path.read_bytes() if path.is_file() else b""
    if not data.strip():
        raise ValueError(f"The Rust toolchain has no standard library notices at {path}.")
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", help="Rust target the binary is built for")
    parser.add_argument("--metadata", type=Path, help="Saved cargo metadata output, instead of running it")
    parser.add_argument("--sysroot", type=Path, help="Rust toolchain folder, instead of asking rustc")
    parser.add_argument("--output", type=Path, help=f"Default: target/<target>/release/{FILENAME}")
    args = parser.parse_args()
    output = args.output or ROOT / "target" / args.target / "release" / FILENAME
    try:
        metadata = json.loads(args.metadata.read_bytes()) if args.metadata else cargo_metadata(args.target)
        content = notices(metadata, args.target)
        rust = rust_notices(args.sysroot)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(content.encode())
        output.with_name(RUST_FILENAME).write_bytes(rust)
    except (OSError, ValueError, KeyError) as error:
        print(f"License notices: {error}", file=sys.stderr)
        sys.exit(1)
    print(output)
