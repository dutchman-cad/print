#!/usr/bin/env python3
"""Build the per-user Windows installer with a verified, private copy of Inno Setup."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.request

INNO_VERSION = "7.1.1"
INNO_URL = ("https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/"
            "innosetup-7.1.1-x64.exe")
INNO_SHA256 = "8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0"
TARGET = "x86_64-pc-windows-msvc"
PAYLOAD = ("dutchman-print.exe", "dutchman-print-app.exe",
           "THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html")
ART_SCALES = (100, 125, 150, 175, 200, 250, 300)


def version_info(version: str) -> str:
    """Keep release candidates ordered below the final release in Windows metadata."""
    match = re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
                         r"(?:-rc\.([1-9][0-9]*))?", version)
    if not match or any(len(part) > 5 for part in match.groups() if part is not None):
        raise ValueError("Use an X.Y.Z or X.Y.Z-rc.N version, with N from 1.")
    major, minor, patch = (int(part) for part in match.groups()[:3])
    revision = int(match[4]) if match[4] else 65535
    if max(major, minor, patch) > 65535 or revision > (65534 if match[4] else 65535):
        raise ValueError("Windows version components must be at most 65535; rc.N at most 65534.")
    return f"{major}.{minor}.{patch}.{revision}"


def require_file(path: Path) -> None:
    if not path.is_file() or path.stat().st_size == 0:
        raise ValueError(f"Missing or empty installer input: {path}")


def inputs(root: Path, binaries: Path) -> None:
    for name in PAYLOAD:
        require_file(binaries / name)
    for name in ("LICENSE", "NOTICE", "assets/icon/DutchmanPrint.ico",
                 "packaging/windows/dutchman-print.iss", "packaging/windows/README.txt"):
        require_file(root / name)
    for kind in ("wizard", "small"):
        for scale in ART_SCALES:
            require_file(root / "packaging/windows" / f"{kind}-{scale}.bmp")
    for name in PAYLOAD[:2]:
        if b"vcruntime" in (binaries / name).read_bytes().lower():
            raise ValueError(f"{name} needs the Visual C++ runtime. Build with .cargo/config.toml "
                             "and without RUSTFLAGS before packaging.")


def sha256(path: Path) -> str:
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def verify_download(path: Path) -> None:
    require_file(path)
    if sha256(path) != INNO_SHA256:
        raise ValueError("Inno Setup SHA-256 does not match. Remove the download and try again.")


def download(path: Path) -> None:
    # A cached file is never trusted without hashing it again.
    if not path.exists():
        with urllib.request.urlopen(INNO_URL, timeout=120) as source, path.open("wb") as output:
            size = 0
            while chunk := source.read(1024 * 1024):
                size += len(chunk)
                if size > 128 * 1024 * 1024:
                    raise ValueError("Inno Setup download exceeds 128 MiB. Check the pinned release.")
                output.write(chunk)
    verify_download(path)


def package(version: str, binaries: Path, root: Path = Path(__file__).resolve().parents[1]) -> Path:
    numeric = version_info(version)
    root, binaries = root.resolve(), binaries.resolve()
    inputs(root, binaries)
    if sys.platform != "win32":
        raise ValueError("Build the Windows installer on a Windows x64 CI machine.")
    work = root / ".lane/windows-installer"
    work.mkdir(parents=True, exist_ok=True)
    temporary = work / "tmp"
    temporary.mkdir(exist_ok=True)
    environment = {**os.environ, "TEMP": str(temporary), "TMP": str(temporary)}
    bootstrap = work / f"innosetup-{INNO_VERSION}-x64.exe"
    download(bootstrap)
    compiler_dir = work / f"inno-{INNO_VERSION}"
    # Reinstall the verified compiler even if a previous build left ISCC.exe behind.
    subprocess.run([str(bootstrap), "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART",
                    "/SP-", "/CURRENTUSER", "/NOICONS", "/TASKS=", f"/DIR={compiler_dir}",
                    f"/LOG={work / 'inno-install.log'}"], check=True, timeout=300, env=environment)
    compiler = compiler_dir / "ISCC.exe"
    require_file(compiler)
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    stem = f"dutchman-print-{version}-{TARGET}-setup"
    archive = dist / f"{stem}.exe"
    # A failed compile must not leave a previous successful artifact looking current.
    for path in (archive, archive.with_suffix(".exe.sha256")):
        path.unlink(missing_ok=True)
    subprocess.run([str(compiler), f"/DAppVersion={version}", f"/DNumericVersion={numeric}",
                    f"/DBinariesDir={binaries}", f"/DRepoRoot={root}",
                    f"/O{dist}", f"/F{stem}", str(root / "packaging/windows/dutchman-print.iss")],
                   check=True, timeout=300, env=environment)
    require_file(archive)
    archive.with_name(archive.name + ".sha256").write_bytes(
        f"{sha256(archive)}  {archive.name}\n".encode("ascii"))
    return archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("binaries_dir", type=Path)
    args = parser.parse_args()
    try:
        print(package(args.version, args.binaries_dir))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Windows installer: {error}\n")
