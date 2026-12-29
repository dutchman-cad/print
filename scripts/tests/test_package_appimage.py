"""Exercise AppRun with stand-ins and packaging refusals without downloads."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]


class AppImageTests(unittest.TestCase):
    def setUp(self):
        (ROOT / ".lane").mkdir(exist_ok=True)
        self.folder = tempfile.TemporaryDirectory(dir=ROOT / ".lane", prefix="appimage tests ")
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        self.appdir = self.root / "Print with spaces.AppDir"
        binaries = self.appdir / "usr/bin"
        binaries.mkdir(parents=True)
        for name in ("dutchman-print", "dutchman-print-app"):
            path = binaries / name
            path.write_text(f"#!{sys.executable}\n"
                            "import json, os, sys\n"
                            "from pathlib import Path\n"
                            "print(json.dumps({'program': Path(sys.argv[0]).name,\n"
                            "                  'arguments': sys.argv[1:],\n"
                            "                  'appimage': os.environ.get('APPIMAGE')}))\n"
                            "sys.exit(int(os.environ.get('STANDIN_EXIT', '0')))\n")
            path.chmod(0o755)
        self.apprun = self.appdir / "AppRun"
        shutil.copyfile(ROOT / "packaging/linux/AppRun", self.apprun)
        self.apprun.chmod(0o755)
        self.environment = dict(os.environ, APPIMAGE=str(self.root / "Print with spaces.AppImage"))
        self.environment.pop("ARGV0", None)

    def run_app(self, *args, argv0=None, executable=None):
        environment = self.environment.copy()
        if argv0 is not None:
            environment["ARGV0"] = argv0
        return subprocess.run([str(executable or self.apprun), *args],
                              capture_output=True, text=True, env=environment, timeout=5)

    def assert_program(self, result, program, arguments):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"program": program, "arguments": arguments,
                                                    "appimage": self.environment["APPIMAGE"]})

    def test_default_and_app_arguments(self):
        self.assert_program(self.run_app(), "dutchman-print-app", [])
        arguments = ["--config", "folder with spaces/print.toml", "--version"]
        self.assert_program(self.run_app(*arguments), "dutchman-print-app", arguments)

    def test_explicit_program_and_spaces_stay_separate(self):
        for name in ("dutchman-print", "dutchman-print-app"):
            arguments = ["--config", "folder with spaces/print.toml", "", "a 'quoted' argument", "*"]
            self.assert_program(self.run_app("--run", name, *arguments), name, arguments)

    def test_runtime_link_name_selects_cli_with_any_first_argument(self):
        for arguments in ([], ["--version"], ["status", "printer with spaces"], ["--config", "a b.toml"]):
            self.assert_program(self.run_app(*arguments, argv0="/a folder/dutchman-print"),
                                "dutchman-print", arguments)
        self.assert_program(self.run_app("--run", "dutchman-print-app", "--version",
                                         argv0="dutchman-print"), "dutchman-print-app", ["--version"])

    def test_link_to_apprun_without_runtime(self):
        link = self.root / "dutchman-print"
        link.symlink_to(self.apprun)
        self.assert_program(self.run_app("--version", executable=link), "dutchman-print", ["--version"])

    def test_unknown_program_missing_selection_and_exit_code(self):
        for args in (("--run",), ("--run", "../not-a-program"), ("--run", "")):
            result = self.run_app(*args)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, "")
            self.assertTrue(result.stderr)
        self.environment["STANDIN_EXIT"] = "17"
        self.assertEqual(self.run_app().returncode, 17)

    def packaging_fixture(self):
        for name in ("scripts/package-appimage.sh", "packaging/linux/AppRun",
                     "packaging/linux/dutchman-print.desktop",
                     "packaging/linux/io.github.dutchman_cad.dutchman_print.metainfo.xml",
                     "assets/icon/dutchman-print.svg", "assets/icon/dutchman-print-256.png",
                     "LICENSE", "NOTICE"):
            destination = self.root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, destination)
        binaries = self.root / "binaries with spaces"
        shutil.copytree(self.appdir / "usr/bin", binaries)
        for name in ("THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html"):
            (binaries / name).write_text("Synthetic notices.\n")
        return binaries

    def run_packager(self, binaries, version="0.1.0", environment=None):
        return subprocess.run(["bash", str(self.root / "scripts/package-appimage.sh"),
                               "x86_64-unknown-linux-gnu", version, str(binaries)],
                              capture_output=True, text=True, timeout=5,
                              env=environment or self.environment)

    def test_missing_inputs_and_invalid_versions_fail_before_download(self):
        binaries = self.packaging_fixture()
        required = [*binaries.iterdir(), self.root / "LICENSE", self.root / "NOTICE",
                    self.root / "packaging/linux/AppRun", self.root / "packaging/linux/dutchman-print.desktop",
                    self.root / "packaging/linux/io.github.dutchman_cad.dutchman_print.metainfo.xml",
                    self.root / "assets/icon/dutchman-print.svg", self.root / "assets/icon/dutchman-print-256.png"]
        for path in required:
            original = path.read_bytes()
            for missing in (True, False):
                with self.subTest(path=path, missing=missing):
                    path.unlink()
                    if not missing:
                        path.touch()
                    result = self.run_packager(binaries)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("Missing or empty package input", result.stderr)
                    path.write_bytes(original)
        for version in ("../0.1.0", "0.1.0\n", "0.1.0-rc.0", "v0.1.0"):
            result = self.run_packager(binaries, version)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Use an X.Y.Z", result.stderr)
        self.assertFalse((self.root / "target").exists())
        self.assertFalse((self.root / "dist").exists())

    def tool_environment(self):
        # Stand-ins satisfy prerequisite discovery only; they must never execute.
        commands = self.root / "commands"
        commands.mkdir()
        for name in ("file", "zsyncmake", "mksquashfs", "timeout"):
            path = commands / name
            path.write_text("#!/bin/sh\nexit 98\n")
            path.chmod(0o755)
        cache = self.root / "tool cache"
        cache.mkdir()
        environment = dict(self.environment, APPIMAGE_TOOLS=str(cache),
                           PATH=str(commands) + os.pathsep + os.environ["PATH"])
        return commands, cache, environment

    def test_cached_tool_with_wrong_checksum_is_refused(self):
        binaries = self.packaging_fixture()
        commands, cache, environment = self.tool_environment()
        curl = commands / "curl"
        curl.write_text("#!/bin/sh\necho 'Downloads are forbidden in this test.' >&2\nexit 97\n")
        curl.chmod(0o755)
        (cache / "appimagetool-1.9.1-x86_64.AppImage").write_bytes(b"Not the pinned tool.")
        result = self.run_packager(binaries, environment=environment)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cached appimagetool-1.9.1-x86_64.AppImage has a different checksum", result.stderr)
        self.assertNotIn("Downloads are forbidden", result.stderr)
        self.assertFalse((self.root / "dist").exists())

    def test_download_with_wrong_checksum_is_not_promoted_to_cache(self):
        binaries = self.packaging_fixture()
        commands, cache, environment = self.tool_environment()
        curl = commands / "curl"
        curl.write_text("#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\n"
                        "  if [ \"$1\" = -o ]; then printf 'Wrong download.' > \"$2\"; exit 0; fi\n"
                        "  shift\ndone\nexit 97\n")
        curl.chmod(0o755)
        result = self.run_packager(binaries, environment=environment)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("downloaded appimagetool-1.9.1-x86_64.AppImage has a different checksum", result.stderr)
        self.assertFalse((cache / "appimagetool-1.9.1-x86_64.AppImage").exists())
        self.assertFalse((self.root / "dist").exists())

    def test_desktop_and_metainfo_are_consistent(self):
        desktop = ROOT / "packaging/linux/dutchman-print.desktop"
        fields = dict(line.split("=", 1) for line in desktop.read_text().splitlines() if "=" in line)
        self.assertEqual(fields["Name"], "Dutchman Print")
        self.assertEqual(fields["GenericName"], "3D printer companion")
        self.assertEqual(fields["Exec"], "dutchman-print-app")
        self.assertEqual(fields["Icon"], "dutchman-print")
        self.assertEqual(fields["Terminal"], "false")
        self.assertEqual(fields["StartupNotify"], "false")
        if shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", str(desktop)], check=True, capture_output=True)
        component = ET.parse(ROOT / "packaging/linux/io.github.dutchman_cad.dutchman_print.metainfo.xml").getroot()
        self.assertEqual(component.findtext("project_license"), "Apache-2.0")
        self.assertEqual(component.findtext("metadata_license"), "Apache-2.0")
        self.assertEqual(component.findtext("launchable"), desktop.name)
        self.assertEqual(component.findtext("url[@type='homepage']"), "https://github.com/dutchman-cad/print")
        self.assertTrue(component.findtext("summary"))
        self.assertEqual(len(component.findall("description/p")), 2)


if __name__ == "__main__":
    unittest.main()
