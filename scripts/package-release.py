#!/usr/bin/env python3
"""Package a built Print binary, or check every archive in dist before drafting a release."""

import argparse
import hashlib
from pathlib import Path
import re
import tarfile
import zipfile

TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
)

NOTICES = "THIRD-PARTY-NOTICES.txt"
RUST_NOTICES = "RUST-LIBRARY-NOTICES.html"


def names(target: str, version: str) -> tuple[str, str, str]:
    """The folder inside the archive, the executable, and the archive file."""
    if target not in TARGETS or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?", version):
        raise ValueError("Use a supported target and an X.Y.Z or X.Y.Z-rc.N version, with N from 1.")
    name = f"dutchman-print-{version}-{target}"
    if "windows" in target:
        return name, "dutchman-print.exe", name + ".zip"
    return name, "dutchman-print", name + ".tar.gz"


def checksum_line(archive: Path) -> bytes:
    checksum = hashlib.sha256()
    with archive.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
    return f"{checksum.hexdigest()}  {archive.name}\n".encode()


def package(target: str, version: str, root: Path = Path(".")) -> Path:
    name, binary, filename = names(target, version)
    built = root / "target" / target / "release"
    # scripts/license-notices.py writes the notices beside the binary they belong to.
    files = [(built / binary, binary), (built / NOTICES, NOTICES), (built / RUST_NOTICES, RUST_NOTICES)]
    files += [(root / item, item) for item in ("README.md", "LICENSE", "NOTICE")]
    files.append((root / "release-notes.md", "CHANGELOG.md"))
    for path, _ in files:
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing or empty package input: {path}")
    # .cargo/config.toml links the C runtime into it; a RUSTFLAGS variable would undo that.
    if "windows" in target and b"vcruntime" in (built / binary).read_bytes().lower():
        raise ValueError(f"{binary} needs the Visual C++ runtime, which a clean Windows does not have. "
                         "Build it with the settings in .cargo/config.toml and without RUSTFLAGS.")
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    archive = dist / filename
    if "windows" in target:
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as output:
            for path, member in files:
                output.write(path, f"{name}/{member}")
    else:
        with tarfile.open(archive, "w:gz") as output:
            for path, member in files:
                def mode(info: tarfile.TarInfo, executable: bool = member == binary):
                    info.mode = 0o755 if executable else 0o644
                    return info
                output.add(path, arcname=f"{name}/{member}", filter=mode)
    # Bytes, because Windows would end a text line with CRLF, which some checksum tools refuse.
    archive.with_name(archive.name + ".sha256").write_bytes(checksum_line(archive))
    return archive


def contents(archive: Path) -> dict[str, tuple[int, bytes]]:
    """Mode and bytes of each member; anything that is not a regular file has none."""
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as source:
            return {item.filename: (item.external_attr >> 16, source.read(item))
                    for item in source.infolist()}
    with tarfile.open(archive) as source:
        return {item.name: (item.mode, source.extractfile(item).read() if item.isreg() else b"")
                for item in source.getmembers()}


def verify(version: str, root: Path = Path(".")) -> None:
    """Refuse a draft unless dist holds exactly the promised archives, each complete."""
    dist = root / "dist"
    archives = {target: dist / names(target, version)[2] for target in TARGETS}
    expected = {name for path in archives.values() for name in (path.name, path.name + ".sha256")}
    found = {path.name for path in dist.iterdir()}
    if found != expected:
        raise ValueError(f"dist is missing {sorted(expected - found)} "
                         f"and has unexpected {sorted(found - expected)}.")
    notes = (root / "release-notes.md").read_bytes()
    for target, archive in archives.items():
        if archive.with_name(archive.name + ".sha256").read_bytes() != checksum_line(archive):
            raise ValueError(f"{archive.name}: the .sha256 file does not match this archive.")
        name, binary, _ = names(target, version)
        try:
            members = contents(archive)
        except (tarfile.TarError, zipfile.BadZipFile, EOFError) as error:
            raise ValueError(f"{archive.name}: cannot be read: {error}") from error
        wanted = {f"{name}/{item}" for item in
                  (binary, "README.md", "LICENSE", "NOTICE", "CHANGELOG.md", NOTICES, RUST_NOTICES)}
        if set(members) != wanted or not all(data for _, data in members.values()):
            raise ValueError(f"{archive.name}: has missing, extra, or empty files.")
        if members[f"{name}/CHANGELOG.md"][1] != notes:
            raise ValueError(f"{archive.name}: CHANGELOG.md differs from the release notes.")
        if "windows" not in target and members[f"{name}/{binary}"][0] & 0o111 != 0o111:
            raise ValueError(f"{archive.name}: {binary} is not executable.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=(*TARGETS, "verify"), help="Target to package, or verify")
    parser.add_argument("version")
    args = parser.parse_args()
    try:
        if args.target == "verify":
            verify(args.version)
            print("All release archives are complete.")
        else:
            print(package(args.target, args.version))
    except (OSError, ValueError) as error:
        parser.exit(1, f"Packaging: {error}\n")
