#!/usr/bin/env python3
"""Headless dmgbuild settings and portable checks for the Mac installer.

The shell script supplies app, background, icon, and version through dmgbuild's
defines. The command line below performs the parts that can also run on Linux.
"""

import argparse
import filecmp
import hashlib
import os
from pathlib import Path
import plistlib
import re
import shutil

APP_NAME = "Dutchman Print.app"
NOTICES = ("THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html")
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")


def bundle_version(version: str) -> str:
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?", version):
        raise ValueError("Use an X.Y.Z or X.Y.Z-rc.N version, with N from 1.")
    return version.split("-", 1)[0]


def bundle_plist(version: str) -> bytes:
    return plistlib.dumps({
        "CFBundleName": "Dutchman Print",
        "CFBundleDisplayName": "Dutchman Print",
        "CFBundleIdentifier": "io.github.dutchman-cad.dutchman-print",
        "CFBundleExecutable": "DutchmanPrint",
        "CFBundleIconFile": "DutchmanPrint.icns",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": bundle_version(version),
        "CFBundleInfoDictionaryVersion": "6.0",
        "LSMinimumSystemVersion": "11.0",
        "LSUIElement": True,
        "NSHighResolutionCapable": True,
        "NSHumanReadableCopyright": "Apache License 2.0",
    }, fmt=plistlib.FMT_XML)


def settings(options: dict) -> dict:
    """Only the app and Applications are visible; all layout metadata is explicit."""
    bundle_version(options["version"])
    return {
        "format": "UDZO",
        "filesystem": "HFS+",
        "files": [options["app"]],
        "symlinks": {"Applications": "/Applications"},
        "badge_icon": None,
        "icon": options["icon"],
        "background": options["background"],
        "window_rect": ((100, 100), (640, 440)),
        "icon_locations": {APP_NAME: (170, 192), "Applications": (470, 192)},
        "icon_size": 112,
        "text_size": 13,
        "default_view": "icon-view",
        "show_icon_preview": False,
        "arrange_by": None,
        "show_toolbar": False,
        "show_sidebar": False,
        "show_status_bar": False,
        "show_tab_view": False,
        "show_pathbar": False,
        # Finder needs no scrollbars: both icons and their labels fit inside
        # the content rectangle, and the background has exactly that size.
        "scroll_position": (0, 0),
        "include_icon_view_settings": True,
        "include_list_view_settings": False,
    }


def require_file(path: Path) -> None:
    if not path.is_file() or path.stat().st_size == 0:
        raise ValueError(f"Missing or empty package input: {path}. Supply it and try again.")


def notice_inputs(arm: Path, intel: Path) -> list[tuple[Path, Path]]:
    """Coalesce identical notices; preserve both targets whenever their bytes differ."""
    result = []
    for name in NOTICES:
        paths = (arm / name, intel / name)
        for path in paths:
            require_file(path)
        if paths[0].read_bytes() == paths[1].read_bytes():
            result.append((paths[0], Path(name)))
        else:
            result.extend((path, Path(target) / name) for path, target in zip(paths, TARGETS))
    return result


def check_inputs(version: str, arm: Path, intel: Path, out: Path, root: Path) -> None:
    bundle_version(version)
    if out.suffix != ".dmg" or "\n" in out.name or "\r" in out.name or "\\" in out.name:
        raise ValueError("Use an output filename ending in .dmg, without backslashes or newlines.")
    if out.exists() or out.with_name(out.name + ".sha256").exists():
        raise ValueError("The output or checksum already exists. Choose a new output filename.")
    for folder in (arm, intel):
        for name in ("dutchman-print", "dutchman-print-app"):
            path = folder / name
            require_file(path)
            if not os.access(path, os.X_OK):
                raise ValueError(f"Package input is not executable: {path}. Restore its executable bit.")
    notice_inputs(arm, intel)
    for name in ("LICENSE", "NOTICE", "assets/icon/DutchmanPrint.icns",
                 "assets/dmg/background.png", "assets/dmg/background@2x.png",
                 "scripts/dmg-requirements.txt"):
        require_file(root / name)


def prepare(version: str, arm: Path, intel: Path, app: Path, root: Path) -> None:
    notices = notice_inputs(arm, intel)
    resources = app / "Contents/Resources"
    for folder in (resources, app / "Contents/MacOS", app / "Contents/Helpers"):
        folder.mkdir(parents=True, exist_ok=True)
    (app / "Contents/Info.plist").write_bytes(bundle_plist(version))
    for name in ("LICENSE", "NOTICE"):
        require_file(root / name)
        shutil.copyfile(root / name, resources / name)
    shutil.copyfile(root / "assets/icon/DutchmanPrint.icns", resources / "DutchmanPrint.icns")
    for source, destination in notices:
        path = resources / destination
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, path)


def check_mounted(mount: Path, original: Path, background: Path) -> None:
    """Check the image's contents, including the resources sealed by code signing."""
    visible = {p.name for p in mount.iterdir() if not p.name.startswith(".")}
    if visible != {APP_NAME, "Applications"}:
        raise ValueError("The image must contain only Dutchman Print.app and the Applications link.")
    applications = mount / "Applications"
    if not applications.is_symlink() or os.readlink(applications) != "/Applications":
        raise ValueError("The image is missing its Applications link.")
    app = mount / APP_NAME
    apps = [p for p in mount.iterdir() if p.suffix == ".app"]
    if apps != [app] or not app.is_dir() or app.is_symlink():
        raise ValueError("The image is missing Dutchman Print.app.")
    require_file(mount / ".DS_Store")
    require_file(mount / ".VolumeIcon.icns")
    if (mount / ".VolumeIcon.icns").read_bytes() != (original / "Contents/Resources/DutchmanPrint.icns").read_bytes():
        raise ValueError("The image's volume icon differs from the packaged icon.")
    # dmgbuild uses a hidden background file. Accept a hidden directory too, so
    # the integrity check does not depend on its internal naming convention.
    backgrounds = (mount / ".background.tiff", mount / ".background" / background.name)
    if not any(path.is_file() and filecmp.cmp(path, background, shallow=False) for path in backgrounds):
        raise ValueError("The image is missing the supplied background artwork.")
    expected = {p.relative_to(original) for p in original.rglob("*") if p.is_file()}
    actual = {p.relative_to(app) for p in app.rglob("*") if p.is_file()}
    if actual != expected:
        raise ValueError("The mounted app's files differ from the packaged app.")
    for relative in expected:
        if not filecmp.cmp(app / relative, original / relative, shallow=False):
            raise ValueError(f"The mounted app has a changed file: {relative}.")
    for relative in ("Contents/MacOS/DutchmanPrint", "Contents/Helpers/dutchman-print"):
        if not os.access(app / relative, os.X_OK):
            raise ValueError(f"The mounted app has a nonexecutable program: {relative}.")


def write_checksum(out: Path) -> None:
    digest = hashlib.sha256()
    with out.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    out.with_name(out.name + ".sha256").write_text(f"{digest.hexdigest()}  {out.name}\n", encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("check-inputs", "prepare"):
        command = commands.add_parser(name)
        command.add_argument("version")
        command.add_argument("arm", type=Path)
        command.add_argument("intel", type=Path)
        command.add_argument("destination", type=Path)
        command.add_argument("root", type=Path)
    mounted = commands.add_parser("check-mounted")
    for name in ("mount", "original", "background"):
        mounted.add_argument(name, type=Path)
    commands.add_parser("checksum").add_argument("out", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "check-inputs":
            check_inputs(args.version, args.arm, args.intel, args.destination, args.root)
        elif args.command == "prepare":
            prepare(args.version, args.arm, args.intel, args.destination, args.root)
        elif args.command == "check-mounted":
            check_mounted(args.mount, args.original, args.background)
        else:
            write_checksum(args.out)
    except (ValueError, OSError) as error:
        parser.exit(1, f"{error}\n")


if "defines" in globals():
    globals().update(settings(defines))
elif __name__ == "__main__":
    main()
