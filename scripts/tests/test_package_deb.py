"""Synthetic Linux package tests; no builds, installation, printers, or network."""

import gzip
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("package_deb", ROOT / "scripts/package-deb.py")
packaging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packaging)


def read_ar(data):
    """Read the simple ar format independently of the writer."""
    if not data.startswith(b"!<arch>\n"):
        raise ValueError("Not an ar archive")
    offset, result = 8, {}
    while offset < len(data):
        header = data[offset:offset + 60]
        if len(header) != 60 or header[-2:] != b"`\n":
            raise ValueError("Invalid ar header")
        name = header[:16].decode().strip().rstrip("/")
        size = int(header[48:58])
        start = offset + 60
        member = data[start:start + size]
        if len(member) != size or name in result:
            raise ValueError("Truncated or repeated ar member")
        result[name] = (header, member)
        offset = start + size + size % 2
    if offset != len(data):
        raise ValueError("Missing ar padding")
    return result


def read_tar(data):
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:xz") as source:
        return {item.name.removeprefix("./"): (item, source.extractfile(item).read() if item.isfile() else b"")
                for item in source.getmembers()}


class DebianTests(unittest.TestCase):
    def setUp(self):
        (ROOT / ".lane").mkdir(exist_ok=True)
        self.folder = tempfile.TemporaryDirectory(dir=ROOT / ".lane")
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        self.binaries = self.root / "binaries with spaces"
        self.binaries.mkdir()
        for name in packaging.PROGRAMS:
            path = self.binaries / name
            path.write_text(f"#!/bin/sh\nprintf '{name} 0.1.0\\n'\n")
            path.chmod(0o600)  # Packaging sets executable bits, independent of source modes.
        for name in packaging.NOTICES:
            (self.binaries / name).write_text("Synthetic license notices.\n")
        for name in ("LICENSE", "NOTICE", "packaging/linux/dutchman-print.desktop",
                     f"packaging/linux/{packaging.METAINFO}", "assets/icon/dutchman-print.svg",
                     "assets/icon/dutchman-print-256.png"):
            destination = self.root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, destination)
        self.environment = patch.dict(os.environ, {"SOURCE_DATE_EPOCH": "1234567890"})
        self.environment.start()
        self.addCleanup(self.environment.stop)

    def package(self, target="x86_64-unknown-linux-gnu", version="0.1.0-rc.1"):
        return packaging.package(target, version, self.binaries, self.root)

    def test_control_paths_modes_owners_times_and_notices(self):
        archive = self.package()
        self.assertEqual(archive.name, "dutchman-print_0.1.0-rc.1_amd64.deb")
        members = read_ar(archive.read_bytes())
        self.assertEqual(list(members), ["debian-binary", "control.tar.xz", "data.tar.xz"])
        self.assertEqual(members["debian-binary"][1], b"2.0\n")
        for header, _ in members.values():
            self.assertEqual(int(header[16:28]), 1234567890)
            self.assertEqual(int(header[28:34]), 0)
            self.assertEqual(int(header[34:40]), 0)
            self.assertEqual(int(header[40:48], 8), 0o100644)
        control = read_tar(members["control.tar.xz"][1])
        self.assertEqual(set(control), {"control"})  # No maintainer scripts.
        fields = dict(line.split(": ", 1) for line in control["control"][1].decode().splitlines()
                      if line and not line.startswith(" "))
        self.assertEqual(fields["Package"], "dutchman-print")
        self.assertEqual(fields["Version"], "0.1.0~rc.1")
        self.assertEqual(fields["Architecture"], "amd64")
        self.assertEqual(fields["Maintainer"], "Dutchman CAD <noreply@github.com>")
        self.assertEqual(fields["Depends"], "libc6 (>= 2.36), ca-certificates, xdg-utils")
        self.assertEqual(fields["Homepage"], "https://github.com/dutchman-cad/print")
        data = read_tar(members["data.tar.xz"][1])
        expected = {"usr/bin/dutchman-print", "usr/bin/dutchman-print-app",
                    "usr/share/applications/dutchman-print.desktop",
                    f"usr/share/metainfo/{packaging.METAINFO}",
                    "usr/share/icons/hicolor/scalable/apps/dutchman-print.svg",
                    "usr/share/icons/hicolor/256x256/apps/dutchman-print.png"}
        expected.update(f"usr/share/doc/dutchman-print/{name}" for name in
                        ("copyright", "changelog.gz", "LICENSE", "NOTICE", *packaging.NOTICES))
        self.assertEqual({name for name, (info, _) in data.items() if info.isfile()}, expected)
        for name, (info, content) in {**control, **data}.items():
            self.assertEqual((info.uid, info.gid, info.uname, info.gname), (0, 0, "root", "root"))
            self.assertEqual(info.mtime, 1234567890)
            self.assertEqual(info.mode, 0o755 if info.isdir() or name.startswith("usr/bin/") else 0o644)
            self.assertTrue(info.isdir() or info.isfile())
            if info.isfile():
                self.assertTrue(content)
        self.assertEqual(list(data), sorted(data))
        for name in (*packaging.NOTICES, "LICENSE", "NOTICE"):
            source = self.binaries / name if name in packaging.NOTICES else self.root / name
            self.assertEqual(data[f"usr/share/doc/dutchman-print/{name}"][1], source.read_bytes())
        copyright_text = data["usr/share/doc/dutchman-print/copyright"][1]
        self.assertIn(b"/usr/share/common-licenses/Apache-2.0", copyright_text)
        log = gzip.decompress(data["usr/share/doc/dutchman-print/changelog.gz"][1]).decode()
        self.assertTrue(log.startswith("dutchman-print (0.1.0~rc.1) stable; urgency=medium\n"))
        self.assertIn("  Fri, 13 Feb 2009 23:31:30 +0000\n", log)
        self.assertIn((self.root / "NOTICE").read_bytes(), copyright_text)
        checksum = f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n".encode()
        self.assertEqual(archive.with_name(archive.name + ".sha256").read_bytes(), checksum)

    def test_byte_identical_despite_changed_source_times_and_modes(self):
        archive = self.package()
        first = archive.read_bytes()
        for path in self.root.rglob("*"):
            if path.is_file():
                os.utime(path, (1700000000, 1700000000))
                path.chmod(0o700)
        self.assertEqual(self.package().read_bytes(), first)

    def test_default_epoch_is_fixed_and_arm64_is_supported(self):
        with patch.dict(os.environ):
            os.environ.pop("SOURCE_DATE_EPOCH", None)
            archive = self.package("aarch64-unknown-linux-gnu", "0.1.0")
        self.assertEqual(archive.name, "dutchman-print_0.1.0_arm64.deb")
        members = read_ar(archive.read_bytes())
        control = read_tar(members["control.tar.xz"][1])["control"]
        self.assertEqual(control[0].mtime, 0)
        self.assertIn(b"Architecture: arm64\n", control[1])

    def test_each_missing_or_empty_input_is_refused(self):
        for path in sorted(self.root.rglob("*")):
            if not path.is_file():
                continue
            content = path.read_bytes()
            for missing in (True, False):
                with self.subTest(path=path, missing=missing):
                    path.unlink()
                    if not missing:
                        path.touch()
                    with self.assertRaisesRegex(ValueError, "Missing or empty package input"):
                        self.package()
                    self.assertFalse((self.root / "dist").exists())
                    path.write_bytes(content)

    def test_versions_targets_and_epoch_are_checked(self):
        self.assertEqual(packaging.debian_version("0.1.0-rc.12"), "0.1.0~rc.12")
        self.assertEqual(packaging.debian_version("0.1.0"), "0.1.0")
        for version in ("v0.1.0", "0.1", "0.1.0\n", "0.1.0-rc.0", "0.1.0-rc.1\n", "../0.1.0"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                self.package(version=version)
        with self.assertRaises(ValueError):
            self.package(target="x86_64-pc-windows-msvc")
        for epoch in ("-1", "not a time", "1000000000000"):
            with patch.dict(os.environ, {"SOURCE_DATE_EPOCH": epoch}), self.assertRaises(ValueError):
                self.package()

    def test_cli_with_optional_and_default_binaries_folder(self):
        scripts = self.root / "scripts"
        scripts.mkdir()
        script = scripts / "package-deb.py"
        shutil.copyfile(ROOT / "scripts/package-deb.py", script)
        for optional in (True, False):
            if optional:
                arguments = [str(self.binaries)]
            else:
                destination = self.root / "target/x86_64-unknown-linux-gnu/release"
                shutil.copytree(self.binaries, destination)
                arguments = []
            result = subprocess.run([sys.executable, str(script), "x86_64-unknown-linux-gnu",
                                     "0.1.0", *arguments], capture_output=True, text=True, check=True)
            self.assertTrue(Path(result.stdout.strip()).is_file())

    @unittest.skipUnless(shutil.which("dpkg-deb"), "dpkg-deb is not installed")
    def test_dpkg_can_read_control_and_payload(self):
        archive = self.package()
        control = subprocess.run(["dpkg-deb", "--field", str(archive)],
                                 capture_output=True, text=True, check=True)
        self.assertIn("Version: 0.1.0~rc.1\n", control.stdout)
        payload = subprocess.run(["dpkg-deb", "--contents", str(archive)],
                                 capture_output=True, text=True, check=True)
        self.assertIn("./usr/bin/dutchman-print-app", payload.stdout)
        self.assertIn("root/root", payload.stdout)


if __name__ == "__main__":
    unittest.main()
