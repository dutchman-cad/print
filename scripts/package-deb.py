#!/usr/bin/env python3
"""Package both Print programs as a reproducible Debian package without dpkg."""

import argparse
from email.utils import formatdate
import gzip
import hashlib
import io
import os
from pathlib import Path
import re
import tarfile

TARGETS = {"x86_64-unknown-linux-gnu": "amd64", "aarch64-unknown-linux-gnu": "arm64"}
PROGRAMS = ("dutchman-print", "dutchman-print-app")
NOTICES = ("THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html")
METAINFO = "io.github.dutchman_cad.dutchman_print.metainfo.xml"


COPYRIGHT = """Dutchman Print
Upstream: https://github.com/dutchman-cad/print
License: Apache-2.0

The whole license is in the LICENSE file beside this one, and on Debian systems in
/usr/share/common-licenses/Apache-2.0.
"""


def changelog(version: str, epoch: int) -> bytes:
    """Debian's own form of a changelog; the real one is with the release."""
    text = (f"dutchman-print ({version}) stable; urgency=medium\n\n"
            "  * See https://github.com/dutchman-cad/print/releases for what is new.\n\n"
            f" -- Dutchman CAD <noreply@github.com>  {formatdate(epoch)[:-5]}+0000\n")
    return gzip.compress(text.encode(), 9, mtime=0)


def debian_version(version: str) -> str:
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?", version):
        raise ValueError("Use an X.Y.Z or X.Y.Z-rc.N version, with N from 1.")
    return version.replace("-rc.", "~rc.")


def read_input(path: Path) -> bytes:
    if not path.is_file() or path.stat().st_size == 0:
        raise ValueError(f"Missing or empty package input: {path}")
    return path.read_bytes()


def inputs(root: Path, binaries: Path) -> dict[str, tuple[int, bytes]]:
    files = {f"usr/bin/{name}": (0o755, read_input(binaries / name)) for name in PROGRAMS}
    doc = "usr/share/doc/dutchman-print"
    for name in NOTICES:
        files[f"{doc}/{name}"] = (0o644, read_input(binaries / name))
    license_text = read_input(root / "LICENSE")
    notice = read_input(root / "NOTICE")
    files[f"{doc}/copyright"] = (0o644, COPYRIGHT.encode() + b"\n" + notice)
    files[f"{doc}/LICENSE"] = (0o644, license_text)
    files[f"{doc}/NOTICE"] = (0o644, notice)
    for source, destination in (
        ("packaging/linux/dutchman-print.desktop", "usr/share/applications/dutchman-print.desktop"),
        (f"packaging/linux/{METAINFO}", f"usr/share/metainfo/{METAINFO}"),
        ("assets/icon/dutchman-print.svg", "usr/share/icons/hicolor/scalable/apps/dutchman-print.svg"),
        ("assets/icon/dutchman-print-256.png", "usr/share/icons/hicolor/256x256/apps/dutchman-print.png"),
    ):
        files[destination] = (0o644, read_input(root / source))
    return files


def tar_xz(files: dict[str, tuple[int, bytes]], epoch: int) -> bytes:
    """Sorted files and parent folders with fixed times and root ownership."""
    directories = {str(parent) for name in files for parent in Path(name).parents
                   if str(parent) != "."}
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w:xz", format=tarfile.GNU_FORMAT) as archive:
        for name in sorted(directories | files.keys()):
            info = tarfile.TarInfo("./" + name)
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = epoch
            if name in directories:
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                archive.addfile(info)
            else:
                info.mode, data = files[name]
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
    return output.getvalue()


def ar_member(name: str, data: bytes, epoch: int) -> bytes:
    header = f"{name:<16}{epoch:<12}{0:<6}{0:<6}{'100644':<8}{len(data):<10}`\n"
    if len(header) != 60:
        raise ValueError("The Debian archive member is too large to store.")
    return header.encode("ascii") + data + (b"\n" if len(data) % 2 else b"")


def package(target: str, version: str, binaries: Path | None = None,
            root: Path = Path(".")) -> Path:
    if target not in TARGETS:
        raise ValueError("Use x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu.")
    # GitHub renames a file with ~ in its name, so the file keeps the release's own version.
    release, version = version, debian_version(version)
    epoch = int(os.environ.get("SOURCE_DATE_EPOCH", "0"))
    if not 0 <= epoch <= 999999999999:
        raise ValueError("SOURCE_DATE_EPOCH must be a nonnegative integer of at most 12 digits.")
    files = inputs(root, binaries if binaries is not None else root / "target" / target / "release")
    files["usr/share/doc/dutchman-print/changelog.gz"] = (0o644, changelog(version, epoch))
    control = (f"Package: dutchman-print\nVersion: {version}\nSection: graphics\nPriority: optional\n"
               f"Architecture: {TARGETS[target]}\nMaintainer: Dutchman CAD <noreply@github.com>\n"
               "Depends: libc6 (>= 2.36), ca-certificates, xdg-utils\n"
               f"Installed-Size: {sum((len(data) + 1023) // 1024 for _, data in files.values())}\n"
               "Homepage: https://github.com/dutchman-cad/print\n"
               "Description: Local 3D printer companion\n"
               " Prepare print jobs with separately installed slicers and open the local\n"
               " print farm in your browser. Includes the dutchman-print command line.\n").encode()
    members = (("debian-binary", b"2.0\n"),
               ("control.tar.xz", tar_xz({"control": (0o644, control)}, epoch)),
               ("data.tar.xz", tar_xz(files, epoch)))
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    archive = dist / f"dutchman-print_{release}_{TARGETS[target]}.deb"
    with archive.open("wb") as output:
        output.write(b"!<arch>\n")
        for name, data in members:
            output.write(ar_member(name, data, epoch))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_name(archive.name + ".sha256").write_bytes(f"{digest}  {archive.name}\n".encode())
    return archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("version")
    parser.add_argument("binaries_dir", nargs="?", type=Path)
    args = parser.parse_args()
    try:
        print(package(args.target, args.version, args.binaries_dir,
                      root=Path(__file__).resolve().parent.parent))
    except (OSError, ValueError, tarfile.TarError) as error:
        parser.exit(1, f"Packaging: {error}\n")
